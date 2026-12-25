// Checks the rules in docs/code-standards.md that a compiler doesn't. It takes
// the sources as a map, so tests/guards can hand it broken ones.
import { Glob } from "bun";

export type Sources = Map<string, string>;
export type Packages = { name: string; dependencies: { name: string }[] }[];

const RUST_MAX = 800;
const COMPONENT_MAX = 300;
const LONG_FILE = /guard:allow-long https:\/\/\S+/;

const SOURCE = /^(crates\/[^/]+|web|plugin-host)\/src\//;
const TEST_FILE = /(_test|_tests|\/tests)\.rs$|\/tests\/|\/__tests__\/|\.(test|spec)\.[cm]?[jt]sx?$/;
// The one test hook a source file may carry: a module whose body is in tests/.
const OUTSIDE_TESTS = /#\[cfg\(test\)\]\s*#\[path = "[^"]*\/tests\/unit-rust\/[^"]+"\]\s*mod \w+;/g;
const INLINE_TEST = /#\[cfg\((?:test\b|[^\]]*\btest\b)[^\]]*\)\]|#\[(?:\w+::)*test\b/;

// Where the only file writer and process starter live.
const FILE_LAYER = /^crates\/moepie-core\/src\/fs_store(\.rs|\/)/;
const PROCESS_LAYER = /^crates\/moepie-core\/src\/proc(\.rs|\/)/;
const RAW_WRITE = /\bfs::write\b|\bFile::(create|create_new|options)\b|\bOpenOptions\b/;
const RAW_PROCESS = /\bprocess::(Command\b|\{[^}]*\bCommand\b)|(?<!clap::)\bCommand::new\b/;

// Match whole host, suffix and endpoint literals, including Rust raw strings.
// Limit bare names to domain endings so protocol keys like response.completed
// and model names like anthropic.claude are not treated as hostnames.
const VENDOR_SOURCE = "crates/moepie-protocol/src/vendor.rs";
const ENDPOINT = /(["'`])((?:https?:\/\/)?\.?(?:[\w{}-]+\.)+[a-z]{2,}\.?(?:[/:?#][^\s"'`]*)?)\1/gi;
const DOMAIN_END = /\.(?:ai|com|cn|io|bot|aws|net|org|dev|app|cloud|co|xyz|tech|me|us|eu|run|pro|online|one|site|world)\.?$/i;
const HOST_CHECK = /\b(?:h|host|hostname|domain|url|endpoint)\b/i;
const CORE = "crates/moepie-core/src";
const REFERRERS = ["https://cline.bot", "https://kilocode.ai"];
// Each exception is tied to a file and an exact value. These are destinations,
// fixed headers, or security checks on credentials and verification links.
const ENDPOINT_VALUES: Record<string, string[]> = {
  [`${CORE}/catalog/cache.rs`]: ["https://models.dev/api.json"],
  [`${CORE}/catalog/fetch.rs`]: ["https://aihubmix.com/api/v1/models"],
  [`${CORE}/catalog/transport.rs`]: REFERRERS,
  "crates/moepie-protocol/src/quirks/headers.rs": REFERRERS,
  [`${CORE}/providers/vertex.rs`]: [
    "aiplatform.googleapis.com", "aiplatform.{loc}.rep.googleapis.com", "{loc}-aiplatform.googleapis.com",
  ],
  [`${CORE}/providers/vertex/client.rs`]: ["https://iamcredentials.googleapis.com/v1", "https://oauth2.googleapis.com/token"],
  [`${CORE}/providers/vertex/grant.rs`]: ["googleapis.com", "https://www.googleapis.com/auth/cloud-platform"],
  [`${CORE}/outage/body.rs`]: ["google.com", ".google.com"],
};

function vendorLiteral(path: string, code: string): string | undefined {
  if (path === VENDOR_SOURCE) return;
  const allowed = ENDPOINT_VALUES[path];
  for (const line of code.split("\n")) {
    for (const match of line.matchAll(ENDPOINT)) {
      const literal = match[2];
      if (!literal || literal.endsWith(".localhost") || allowed?.includes(literal)) continue;
      if (literal.includes("://") || DOMAIN_END.test(literal) || HOST_CHECK.test(line.slice(0, match.index))) {
        return literal;
      }
    }
  }
}

// What each crate may depend on inside this workspace.
const LAYERS: Record<string, string[]> = {
  "moepie-protocol": [],
  "moepie-core": ["moepie-protocol"],
  "moepie-gateway": ["moepie-core", "moepie-protocol"],
  "moepie-agent": ["moepie-core"],
  "moepie-server": ["moepie-agent", "moepie-core", "moepie-gateway", "moepie-protocol"],
  "moepie-cli": ["moepie-core", "moepie-server"],
  "moepie-desktop": ["moepie-core", "moepie-server"],
  "moepie-conformance": [],
};

const lines = (text: string) => text.split("\n").length - (text.endsWith("\n") ? 1 : 0);
const withoutComments = (text: string) => text.replace(/^\s*\/\/.*$/gm, "");

export function checkSources(sources: Sources): string[] {
  const problems: string[] = [];
  for (const [path, text] of sources) {
    if (!SOURCE.test(path)) continue;
    if (TEST_FILE.test(path)) problems.push(`${path}: tests belong in tests/ (R-ARCH-01)`);

    const max = path.endsWith(".rs") ? RUST_MAX : path.endsWith(".tsx") ? COMPONENT_MAX : 0;
    if (max && lines(text) > max && !LONG_FILE.test(text)) {
      problems.push(`${path}: ${lines(text)} lines, over ${max}; split it (R-ARCH-02)`);
    }

    const code = withoutComments(text);
    const vendor = vendorLiteral(path, code);
    if (vendor) problems.push(`${path}: move vendor matching for ${vendor} to ${VENDOR_SOURCE} (R-PROTO-07)`);

    if (!path.endsWith(".rs")) continue;
    if (INLINE_TEST.test(code.replace(OUTSIDE_TESTS, ""))) {
      problems.push(`${path}: test code inside a source file (R-ARCH-01)`);
    }
    if (RAW_WRITE.test(code) && !FILE_LAYER.test(path)) {
      problems.push(`${path}: writes a file without fs_store (R-IO-02)`);
    }
    if (RAW_PROCESS.test(code) && !PROCESS_LAYER.test(path)) {
      problems.push(`${path}: starts a process without proc (R-IO-07)`);
    }
  }
  return problems;
}

export function checkLayers(packages: Packages): string[] {
  const ours = new Set(packages.map((p) => p.name));
  const problems: string[] = [];
  for (const { name, dependencies } of packages) {
    if (name === "moepie-unit-tests") continue;
    const allowed = LAYERS[name];
    if (!allowed) {
      problems.push(`${name}: not in the crate layers of scripts/guard.ts (R-ARCH-03)`);
      continue;
    }
    for (const dep of dependencies) {
      if (ours.has(dep.name) && !allowed.includes(dep.name)) {
        problems.push(`${name}: may not depend on ${dep.name} (R-ARCH-03)`);
      }
    }
  }
  return problems;
}

async function readSources(root: string): Promise<Sources> {
  const sources: Sources = new Map();
  for (const pattern of ["crates/*/src/**/*", "web/src/**/*", "plugin-host/src/**/*"]) {
    for await (const file of new Glob(pattern).scan({ cwd: root })) {
      sources.set(file.replaceAll("\\", "/"), await Bun.file(`${root}/${file}`).text());
    }
  }
  return sources;
}

if (import.meta.main) {
  const root = `${import.meta.dir}/..`;
  const sources = await readSources(root);
  const meta = Bun.spawnSync(["cargo", "metadata", "--no-deps", "--locked", "--format-version", "1"], { cwd: root });
  if (!meta.success) throw new Error(`cargo metadata failed:\n${meta.stderr}`);
  const { packages } = JSON.parse(meta.stdout.toString()) as { packages: Packages };
  if (!sources.size || !packages.length) throw new Error("guard found nothing to check");

  const problems = [...checkSources(sources), ...checkLayers(packages)];
  for (const p of problems) console.error(p);
  console.log(`guard: ${sources.size} files, ${packages.length} crates, ${problems.length} problems`);
  if (problems.length) process.exit(1);
}
