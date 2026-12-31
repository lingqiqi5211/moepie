import { expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";

test("a fresh embedded host includes every relative import reachable from main", () => {
  const env = readFileSync(resolve(import.meta.dir, "../../crates/moepie-core/src/plugins/environment.rs"), "utf8");
  const entries = env.split("embed!(")[1]!.split(");")[0]!;
  const seen = new Set<string>();
  function visit(name: string) {
    if (seen.has(name)) return;
    seen.add(name);
    expect(entries).toContain(`"${name}"`);
    const source = readFileSync(resolve(import.meta.dir, "../../plugin-host/src", name), "utf8");
    for (const [, relative] of source.matchAll(/(?:from\s+|import\s*\(?)["']\.\/([^"']+\.ts)["']/g)) visit(relative!);
  }
  visit("main.ts");
  expect(seen.has("renew-lock.ts")).toBe(true);
  expect(seen.has("legacy-checkin-http.ts")).toBe(true);
  expect(env).toContain('include_bytes!("../../../../configs/legacy-checkin-targets.json")');
});
