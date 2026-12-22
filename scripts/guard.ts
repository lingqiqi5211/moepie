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

    if (!path.endsWith(".rs")) continue;
    const code = withoutComments(text);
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
