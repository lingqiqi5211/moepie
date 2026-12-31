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
const ENDPOINT = /(["'`])((?:(?:https?|wss?):\/\/)?\.?(?:[\w{}-]+\.)+[a-z]{2,}\.?(?:[/:?#][^\s"'`]*)?)\1/gi;
const DOMAIN_END = /\.(?:ai|com|cn|io|bot|aws|net|org|dev|app|cloud|co|xyz|tech|me|us|eu|run|pro|online|one|site|world)\.?$/;
// Reserved for documentation (RFC 2606), so never a vendor.
const EXAMPLE_HOST = /(?:^|\.)example(?:\.(?:com|net|org))?$/;
// Other domain endings count only where the literal is compared with a host:
// what comes right before it, or the open match block whose pattern it is.
const HOST_NAME = String.raw`\b(?:h|host|hostname|domain|url|endpoint)\b`;
const HOST_COMPARED = new RegExp(
  HOST_NAME + String.raw`(?:\s*\.\s*\w+\([^()"]*\))*\s*(?:[!=]==?|\.\s*(?:eq|eq_ignore_ascii_case|contains|includes|(?:starts|ends)(?:_with|With)|strip_(?:prefix|suffix))\()\s*&?(?:Some\()?r?#*$`,
);
const HOST_MATCHES = new RegExp(String.raw`\bmatches!\([^,;]*${HOST_NAME}[^,;]*,[^;)]*$`);
const HOST_MATCH = new RegExp(String.raw`\bmatch\s[^{};]*${HOST_NAME}[^{};]*\{`, "g");
const PATTERN_END = /^#*\)?\s*(?:=>|\||if\b)/;
const CORE = "crates/moepie-core/src";
const REFERRERS = ["https://cline.bot", "https://kilocode.ai"];
// Each exception is tied to a file and an exact value. These are destinations,
// fixed headers, or security checks on credentials and verification links.
const ENDPOINT_VALUES: Record<string, string[]> = {
  // Validate the exact import link origin locally. No request goes to this host.
  [`${CORE}/providers/import.rs`]: ["usemagpie.ai"],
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

// Blank comments but not strings, which can hold "//" themselves. A lone quote
// is a lifetime in Rust, so only scripts have single-quoted strings.
const RUST_TOKENS = /r(#*)"[\s\S]*?"\1|'(?:\\.|[^\\'\n])'|"(?:\\[\s\S]|[^\\"])*"|\/\/.*|\/\*[\s\S]*?\*\//g;
const SCRIPT_TOKENS = /(["'])(?:\\.|(?!\1)[^\\\n])*\1|`(?:\\[\s\S]|[^\\`])*`|\/\/.*|\/\*[\s\S]*?\*\//g;
const blankComments = (path: string, text: string) =>
  text.replace(path.endsWith(".rs") ? RUST_TOKENS : SCRIPT_TOKENS, (token) => (/^\/[/*]/.test(token) ? " " : token));

function inHostMatch(before: string, after: string): boolean {
  if (!PATTERN_END.test(after)) return false;
  return [...before.matchAll(HOST_MATCH)].some((m) => {
    let depth = 1;
    for (const c of before.slice(m.index + m[0].length)) {
      if (c === "{") depth++;
      else if (c === "}" && --depth === 0) return false;
    }
    return true;
  });
}

function vendorLiteral(path: string, text: string): string | undefined {
  if (path === VENDOR_SOURCE) return;
  const allowed = ENDPOINT_VALUES[path];
  const code = blankComments(path, text);
  for (const match of code.matchAll(ENDPOINT)) {
    const literal = match[2];
    if (!literal || allowed?.includes(literal)) continue;
    const host = literal.replace(/^\w+:\/\//, "").replace(/[/:?#].*$/, "");
    if (host.endsWith(".localhost") || EXAMPLE_HOST.test(host)) continue;
    const before = code.slice(0, match.index);
    if (
      literal.includes("://") || (DOMAIN_END.test(host) && host === host.toLowerCase()) || HOST_COMPARED.test(before.slice(-300)) ||
      HOST_MATCHES.test(before.slice(-1000)) || inHostMatch(before, code.slice(match.index + match[0].length))
    ) {
      return literal;
    }
  }
}

// What each crate may depend on inside this workspace.
const LAYERS: Record<string, string[]> = {
  "moepie-protocol": [],
  "moepie-win-acl": [],
  "moepie-core": ["moepie-protocol", "moepie-win-acl"],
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
    const vendor = vendorLiteral(path, text);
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
    const allowed = name === "moepie-unit-tests"
      ? [...ours].filter((dep) => dep !== "moepie-win-acl")
      : LAYERS[name];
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
