import { execFileSync } from 'node:child_process';
import { appendFileSync, mkdirSync, mkdtempSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { basename, join, posix } from 'node:path';
import { fileURLToPath } from 'node:url';
import { inflateRawSync } from 'node:zlib';

const CODEMAGIC_BASE = (process.env.CODEMAGIC_API_BASE || 'https://codemagic.io').replace(/\/+$/, '');
const GITHUB_BASE = (process.env.GITHUB_API_URL || 'https://api.github.com').replace(/\/+$/, '');
const TERMINAL_STATUSES = new Set(['finished', 'failed', 'canceled', 'timeout', 'skipped']);

function setOutput(key, value) {
  if (process.env.GITHUB_OUTPUT) {
    appendFileSync(process.env.GITHUB_OUTPUT, `${key}=${value}\n`);
  }
}

function appendSummary(line) {
  if (process.env.GITHUB_STEP_SUMMARY) {
    appendFileSync(process.env.GITHUB_STEP_SUMMARY, `${line}\n`);
  }
}

async function fetchJson(url, options = {}) {
  const res = await fetch(url, options);
  const text = await res.text();
  let json = null;
  if (text) {
    try {
      json = JSON.parse(text);
    } catch {
      json = null;
    }
  }
  if (!res.ok) {
    const detail = json?.message || json?.error || text.slice(0, 400);
    throw new Error(`HTTP ${res.status} ${options.method || 'GET'} ${url}: ${detail}`);
  }
  return json;
}

export async function listExistingDarwinArtifacts({ repo, runId, ghToken, githubBase = GITHUB_BASE }) {
  const names = new Set();
  for (let page = 1; ; page++) {
    const url = `${githubBase}/repos/${repo}/actions/runs/${runId}/artifacts?per_page=100&page=${page}`;
    const data = await fetchJson(url, {
      headers: {
        Authorization: `Bearer ${ghToken}`,
        Accept: 'application/vnd.github+json',
        'X-GitHub-Api-Version': '2022-11-28',
      },
    });
    const list = data?.artifacts || [];
    for (const a of list) {
      if (!a.expired && a.name) names.add(a.name);
    }
    if (list.length < 100) break;
  }
  return names;
}

export function missingDarwinArches(existingArtifactNames) {
  return ['arm64', 'amd64'].filter((arch) => !existingArtifactNames.has(`build-darwin-${arch}`));
}

async function downloadCodemagicArtifact(art, label, apiToken) {
  if (!art?.short_lived_download_url) {
    throw new Error(`Codemagic artifact ${label} has no download URL`);
  }
  let dlRes = await fetch(art.short_lived_download_url);
  if (dlRes.status === 401 || dlRes.status === 403) {
    dlRes = await fetch(art.short_lived_download_url, {
      headers: { 'x-auth-token': apiToken },
    });
  }
  if (!dlRes.ok) {
    throw new Error(`Failed downloading ${label} from Codemagic: HTTP ${dlRes.status}`);
  }
  const buf = Buffer.from(await dlRes.arrayBuffer());
  if (buf.length === 0) {
    throw new Error(`Downloaded empty artifact ${label}`);
  }
  if (typeof art.size_in_bytes === 'number' && art.size_in_bytes > 0 && buf.length !== art.size_in_bytes) {
    throw new Error(`Artifact ${label} size mismatch: downloaded ${buf.length} bytes, expected ${art.size_in_bytes}`);
  }
  return buf;
}

// Extract a file matching `wanted` (by basename) from a Codemagic *_artifacts.zip
// bundle. Codemagic exposes standard formats like .zip individually, but packs
// non-standard formats such as .dmg into `<project>_<build>_artifacts.zip`.
export function extractFileFromZipBuffer(zipBuf, wanted) {
  const minEocd = Math.max(0, zipBuf.length - 65557);
  let eocd = -1;
  for (let i = zipBuf.length - 22; i >= minEocd; i--) {
    if (zipBuf.readUInt32LE(i) === 0x06054b50) {
      eocd = i;
      break;
    }
  }
  if (eocd < 0) return null;

  const cdSize = zipBuf.readUInt32LE(eocd + 12);
  const cdOffset = zipBuf.readUInt32LE(eocd + 16);
  if (cdSize === 0xffffffff || cdOffset === 0xffffffff) {
    return extractViaUnzipCli(zipBuf, wanted);
  }

  let pos = cdOffset;
  const cdEnd = cdOffset + cdSize;
  while (pos + 46 <= cdEnd && pos + 46 <= zipBuf.length) {
    if (zipBuf.readUInt32LE(pos) !== 0x02014b50) break;
    const method = zipBuf.readUInt16LE(pos + 10);
    const compSize = zipBuf.readUInt32LE(pos + 20);
    const uncompSize = zipBuf.readUInt32LE(pos + 24);
    const nameLen = zipBuf.readUInt16LE(pos + 28);
    const extraLen = zipBuf.readUInt16LE(pos + 30);
    const commentLen = zipBuf.readUInt16LE(pos + 32);
    const localOff = zipBuf.readUInt32LE(pos + 42);
    const entryName = zipBuf.subarray(pos + 46, pos + 46 + nameLen).toString('utf8');
    pos += 46 + nameLen + extraLen + commentLen;

    if (posix.basename(entryName.replaceAll('\\', '/')) !== wanted) continue;
    if (compSize === 0xffffffff || uncompSize === 0xffffffff || localOff === 0xffffffff) {
      return extractViaUnzipCli(zipBuf, wanted);
    }
    if (localOff + 30 > zipBuf.length || zipBuf.readUInt32LE(localOff) !== 0x04034b50) {
      throw new Error(`Corrupt local header for ${entryName} in Codemagic artifacts bundle`);
    }
    const lNameLen = zipBuf.readUInt16LE(localOff + 26);
    const lExtraLen = zipBuf.readUInt16LE(localOff + 28);
    const dataStart = localOff + 30 + lNameLen + lExtraLen;
    const compressed = zipBuf.subarray(dataStart, dataStart + compSize);
    let out;
    if (method === 0) {
      out = Buffer.from(compressed);
    } else if (method === 8) {
      out = inflateRawSync(compressed);
    } else {
      return extractViaUnzipCli(zipBuf, wanted);
    }
    if (out.length !== uncompSize) {
      throw new Error(`Extracted ${wanted} size mismatch: got ${out.length} bytes, expected ${uncompSize}`);
    }
    return { entryName, data: out };
  }
  return null;
}

function extractViaUnzipCli(zipBuf, wanted) {
  const dir = mkdtempSync(join(tmpdir(), 'cm-bundle-'));
  try {
    const zipPath = join(dir, 'bundle.zip');
    writeFileSync(zipPath, zipBuf);
    const entries = execFileSync('unzip', ['-Z1', zipPath], { encoding: 'utf8' })
      .split(/\r?\n/)
      .map((s) => s.trim())
      .filter(Boolean);
    const entryName = entries.find((e) => posix.basename(e.replaceAll('\\', '/')) === wanted);
    if (!entryName) return null;
    const data = execFileSync('unzip', ['-p', zipPath, entryName], { maxBuffer: 512 * 1024 * 1024 });
    return { entryName, data };
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

export async function triggerAndDownloadCodemagic({
  appId,
  apiToken,
  workflowId = 'release-darwin',
  branch = 'main',
  instanceType = 'mac_mini_m2',
  sha,
  version,
  arch,
  outDir,
  codemagicBase = CODEMAGIC_BASE,
  pollIntervalMs = 15_000,
  timeoutMs = 25 * 60_000,
}) {
  const headers = {
    'Content-Type': 'application/json',
    'x-auth-token': apiToken,
  };

  console.log(`Starting Codemagic fallback build (${workflowId}) for darwin/${arch} at ${sha} (v${version})...`);
  const started = await fetchJson(`${codemagicBase}/api/v3/apps/${encodeURIComponent(appId)}/builds`, {
    method: 'POST',
    headers,
    body: JSON.stringify({
      workflow_id: workflowId,
      branch,
      instance_type: instanceType,
      labels: ['github-fallback', `v${version}`, `darwin-${arch}`],
      environment: {
        variables: {
          RELEASE_SHA: sha,
          RELEASE_VERSION: version,
          RELEASE_ARCH: arch,
        },
      },
    }),
  });

  const buildId = started?.data?.id;
  if (!buildId) {
    throw new Error(`Codemagic did not return data.id: ${JSON.stringify(started)}`);
  }
  console.log(`Codemagic build started: ${buildId} (https://codemagic.io/app/${appId}/build/${buildId})`);

  const deadline = Date.now() + timeoutMs;
  let lastStatus = '';
  let buildData = null;

  while (true) {
    const res = await fetchJson(`${codemagicBase}/api/v3/builds/${encodeURIComponent(buildId)}`, {
      headers: { 'x-auth-token': apiToken },
    });
    buildData = res?.data;
    const status = buildData?.status || 'unknown';
    if (status !== lastStatus) {
      console.log(`Codemagic build ${buildId} (darwin/${arch}): ${status}`);
      lastStatus = status;
    }
    if (TERMINAL_STATUSES.has(status)) {
      break;
    }
    if (Date.now() >= deadline) {
      try {
        await fetch(`${codemagicBase}/api/v3/builds/${encodeURIComponent(buildId)}/cancel`, {
          method: 'POST',
          headers: { 'x-auth-token': apiToken },
        });
      } catch {
        // Best-effort cancel on timeout.
      }
      throw new Error(`Codemagic build ${buildId} timed out after ${Math.round(timeoutMs / 60_000)}m (last status: ${status})`);
    }
    await new Promise((r) => setTimeout(r, pollIntervalMs));
  }

  if (buildData.status !== 'finished') {
    let actionSummary = '';
    try {
      const actionsRes = await fetchJson(`${codemagicBase}/api/v3/builds/${encodeURIComponent(buildId)}/actions`, {
        headers: { 'x-auth-token': apiToken },
      });
      const failedActions = (actionsRes?.data || [])
        .filter((a) => a.status && a.status !== 'finished' && a.status !== 'skipped')
        .map((a) => `${a.name}: ${a.status}`);
      if (failedActions.length) actionSummary = ` (${failedActions.join(', ')})`;
    } catch {
      // Ignore action lookup failures when reporting build error.
    }
    throw new Error(`Codemagic build ${buildId} ended with status "${buildData.status}"${actionSummary}`);
  }

  const wantedNames = [`moepie-darwin-${arch}.dmg`, `moepie-darwin-${arch}.zip`];
  const artifacts = buildData.artifacts || [];
  const archDir = join(outDir, arch);
  mkdirSync(archDir, { recursive: true });

  let bundleCache = null;
  const loadBundle = async () => {
    if (bundleCache) return bundleCache;
    const bundleArt = artifacts.find((a) => /_artifacts\.zip$/i.test(a.name || ''));
    if (!bundleArt) return null;
    console.log(`Downloading Codemagic artifact bundle ${bundleArt.name}...`);
    const zipBuf = await downloadCodemagicArtifact(bundleArt, bundleArt.name, apiToken);
    bundleCache = { name: bundleArt.name, zipBuf };
    return bundleCache;
  };

  for (const wanted of wantedNames) {
    const art = artifacts.find((a) => a.name === wanted || basename(a.name || '') === wanted);
    let buf;
    if (art) {
      buf = await downloadCodemagicArtifact(art, wanted, apiToken);
    } else {
      const bundle = await loadBundle();
      const extracted = bundle ? extractFileFromZipBuffer(bundle.zipBuf, wanted) : null;
      if (!extracted || extracted.data.length === 0) {
        const got = artifacts.map((a) => a.name).join(', ') || '(none)';
        throw new Error(`Codemagic build ${buildId} missing artifact ${wanted}; found: ${got}`);
      }
      buf = extracted.data;
      console.log(`Extracted ${wanted} (${extracted.entryName}) from ${bundle.name}`);
    }
    const dest = join(archDir, wanted);
    writeFileSync(dest, buf);
    console.log(`Downloaded ${wanted} (${statSync(dest).size} bytes)`);
  }

  return { buildId, arch, files: wantedNames.map((n) => join(archDir, n)) };
}

async function main() {
  const repo = process.env.GITHUB_REPOSITORY;
  const runId = process.env.GITHUB_RUN_ID;
  const ghToken = process.env.GH_TOKEN;
  const sha = process.env.RELEASE_SHA;
  const version = process.env.RELEASE_VERSION;
  const appId = (process.env.CODEMAGIC_APP_ID || '').trim();
  const apiToken = (process.env.CODEMAGIC_API_TOKEN || '').trim();
  const workflowId = (process.env.CODEMAGIC_WORKFLOW_ID || 'release-darwin').trim();
  const branch = (process.env.CODEMAGIC_BRANCH || 'main').trim();
  const outDir = process.env.OUT_DIR || 'dist-fallback';

  if (!repo || !runId || !ghToken || !sha || !version) {
    throw new Error('Missing required env vars: GITHUB_REPOSITORY, GITHUB_RUN_ID, GH_TOKEN, RELEASE_SHA, RELEASE_VERSION');
  }

  const existing = await listExistingDarwinArtifacts({ repo, runId, ghToken });
  const missing = missingDarwinArches(existing);
  console.log(`Existing Darwin artifacts: ${[...existing].filter((n) => n.startsWith('build-darwin-')).join(', ') || '(none)'}`);
  console.log(`Missing Darwin arches to build via Codemagic: ${missing.join(', ') || '(none)'}`);

  const built = { arm64: false, amd64: false };

  if (missing.length === 0) {
    setOutput('built_arm64', 'false');
    setOutput('built_amd64', 'false');
    appendSummary('Codemagic macOS fallback: all Darwin artifacts already built by GitHub Actions.');
    return;
  }

  if (!appId || !apiToken) {
    throw new Error(
      `GitHub macOS build is missing [${missing.join(', ')}], and CODEMAGIC_APP_ID / CODEMAGIC_API_TOKEN secrets are not configured.`,
    );
  }

  // Free Codemagic accounts allow 1 concurrent build, so build missing arches sequentially.
  try {
    for (const arch of missing) {
      const result = await triggerAndDownloadCodemagic({
        appId,
        apiToken,
        workflowId,
        branch,
        sha,
        version,
        arch,
        outDir,
      });
      built[arch] = true;
      appendSummary(`- Codemagic fallback built \`darwin/${arch}\` (build \`${result.buildId}\`) for \`v${version}\`.`);
    }
  } finally {
    setOutput('built_arm64', String(built.arm64));
    setOutput('built_amd64', String(built.amd64));
  }
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) {
  main().catch((err) => {
    console.error(err?.stack || String(err));
    process.exit(1);
  });
}
