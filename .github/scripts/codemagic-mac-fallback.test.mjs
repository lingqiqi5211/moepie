import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { deflateRawSync } from 'node:zlib';

import { extractFileFromZipBuffer, triggerAndDownloadCodemagic } from './codemagic-mac-fallback.mjs';

// Minimal valid ZIP builder (STORE or DEFLATE) so tests need no external zip binary.
function buildZip(entries) {
  const localParts = [];
  const centralParts = [];
  let offset = 0;
  for (const { name, data, compress = false } of entries) {
    const nameBuf = Buffer.from(name, 'utf8');
    const raw = Buffer.isBuffer(data) ? data : Buffer.from(data);
    const body = compress ? deflateRawSync(raw) : raw;
    const method = compress ? 8 : 0;

    const local = Buffer.alloc(30);
    local.writeUInt32LE(0x04034b50, 0);
    local.writeUInt16LE(20, 4);
    local.writeUInt16LE(method, 8);
    local.writeUInt32LE(body.length, 18);
    local.writeUInt32LE(raw.length, 22);
    local.writeUInt16LE(nameBuf.length, 26);
    localParts.push(local, nameBuf, body);

    const central = Buffer.alloc(46);
    central.writeUInt32LE(0x02014b50, 0);
    central.writeUInt16LE(20, 4);
    central.writeUInt16LE(20, 6);
    central.writeUInt16LE(method, 10);
    central.writeUInt32LE(body.length, 20);
    central.writeUInt32LE(raw.length, 24);
    central.writeUInt16LE(nameBuf.length, 28);
    central.writeUInt32LE(offset, 42);
    centralParts.push(central, nameBuf);

    offset += local.length + nameBuf.length + body.length;
  }
  const cd = Buffer.concat(centralParts);
  const eocd = Buffer.alloc(22);
  eocd.writeUInt32LE(0x06054b50, 0);
  eocd.writeUInt16LE(entries.length, 8);
  eocd.writeUInt16LE(entries.length, 10);
  eocd.writeUInt32LE(cd.length, 12);
  eocd.writeUInt32LE(offset, 16);
  return Buffer.concat([...localParts, cd, eocd]);
}

test('extractFileFromZipBuffer handles stored and deflated nested entries', () => {
  const dmgBytes = Buffer.from('fake-dmg-content-1234567890');
  const zip = buildZip([
    { name: 'logs/build.log', data: 'ok', compress: false },
    { name: 'dist/moepie-darwin-arm64.dmg', data: dmgBytes, compress: true },
  ]);
  const got = extractFileFromZipBuffer(zip, 'moepie-darwin-arm64.dmg');
  assert.ok(got);
  assert.equal(got.entryName, 'dist/moepie-darwin-arm64.dmg');
  assert.deepEqual(got.data, dmgBytes);
  assert.equal(extractFileFromZipBuffer(zip, 'missing.dmg'), null);
});

test('triggerAndDownloadCodemagic extracts dmg from Codemagic _artifacts.zip bundle', async () => {
  const dmgBytes = Buffer.from('DMG-ARM64-PAYLOAD');
  const zipBytes = Buffer.from('ZIP-ARM64-PAYLOAD');
  const bundleZip = buildZip([
    { name: 'moepie-darwin-arm64.dmg', data: dmgBytes, compress: true },
  ]);

  let serverUrl = '';
  const server = createServer((req, res) => {
    if (req.method === 'POST' && req.url === '/api/v3/apps/app-1/builds') {
      res.writeHead(200, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify({ data: { id: 'build-1' } }));
      return;
    }
    if (req.method === 'GET' && req.url === '/api/v3/builds/build-1') {
      res.writeHead(200, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify({
        data: {
          status: 'finished',
          artifacts: [
            {
              name: 'moepie-darwin-arm64.zip',
              size_in_bytes: zipBytes.length,
              short_lived_download_url: `${serverUrl}/dl/moepie-darwin-arm64.zip`,
            },
            {
              name: 'moepie_1_artifacts.zip',
              size_in_bytes: bundleZip.length,
              short_lived_download_url: `${serverUrl}/dl/moepie_1_artifacts.zip`,
            },
          ],
        },
      }));
      return;
    }
    if (req.url === '/dl/moepie-darwin-arm64.zip') {
      res.writeHead(200);
      res.end(zipBytes);
      return;
    }
    if (req.url === '/dl/moepie_1_artifacts.zip') {
      res.writeHead(200);
      res.end(bundleZip);
      return;
    }
    res.writeHead(404);
    res.end();
  });

  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  const addr = server.address();
  serverUrl = `http://127.0.0.1:${addr.port}`;
  const outDir = mkdtempSync(join(tmpdir(), 'cm-fallback-test-'));

  try {
    const result = await triggerAndDownloadCodemagic({
      appId: 'app-1',
      apiToken: 'tok-test',
      sha: '9'.repeat(40),
      version: '0.1.16',
      arch: 'arm64',
      outDir,
      codemagicBase: serverUrl,
      pollIntervalMs: 10,
      timeoutMs: 5000,
    });
    assert.equal(result.buildId, 'build-1');
    assert.deepEqual(readFileSync(join(outDir, 'arm64', 'moepie-darwin-arm64.dmg')), dmgBytes);
    assert.deepEqual(readFileSync(join(outDir, 'arm64', 'moepie-darwin-arm64.zip')), zipBytes);
  } finally {
    server.close();
    rmSync(outDir, { recursive: true, force: true });
  }
});
