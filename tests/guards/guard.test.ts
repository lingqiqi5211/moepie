import { describe, expect, test } from "bun:test";
import { checkLayers, checkSources } from "../../scripts/guard.ts";

const check = (path: string, text: string) => checkSources(new Map([[path, text]]));
const core = "crates/moepie-core/src/quota.rs";

describe("tests stay out of the sources", () => {
  test.each([
    ["crates/moepie-core/src/quota_test.rs", ""],
    ["crates/moepie-core/src/tests.rs", ""],
    ["web/src/App.test.tsx", ""],
    ["plugin-host/src/__tests__/rpc.ts", ""],
    [core, "#[cfg(test)]\nmod tests {\n    fn a() {}\n}\n"],
    [core, "#[cfg(all(test, unix))]\nmod tests;\n"],
    [core, "#[tokio::test]\nasync fn a() {}\n"],
    [core, '#[cfg(test)]\n#[path = "../../../tests/unit-rust/src/private/q.rs"]\nmod tests;\n#[test]\nfn a() {}\n'],
  ])("%s is refused", (path, text) => {
    expect(check(path, text)).toEqual([expect.stringContaining("R-ARCH-01")]);
  });

  test("a module kept in tests/unit-rust is allowed", () => {
    expect(check(core, '#[cfg(test)]\n#[path = "../../../tests/unit-rust/src/private/q.rs"]\nmod tests;\n')).toEqual([]);
  });
});

describe("file length", () => {
  test("counts to the limit exactly", () => {
    expect(check(core, "\n".repeat(800))).toEqual([]);
    expect(check(core, "\n".repeat(801))).toEqual([expect.stringContaining("R-ARCH-02")]);
    expect(check("web/src/App.tsx", "\n".repeat(301))).toEqual([expect.stringContaining("R-ARCH-02")]);
  });

  test("a longer file needs the issue that will split it", () => {
    const long = "\n".repeat(900);
    expect(check(core, `// guard:allow-long\n${long}`)).toHaveLength(1);
    expect(check(core, `// guard:allow-long https://github.com/lingqiqi5211/moepie/issues/1\n${long}`)).toEqual([]);
  });
});

describe("files and processes go through their layer", () => {
  test.each([
    ["std::fs::write(p, b)?;", "R-IO-02"],
    ["let f = File::create(p)?;", "R-IO-02"],
    ["OpenOptions::new().append(true);", "R-IO-02"],
    ['std::process::Command::new("git");', "R-IO-07"],
    ["use std::process::{Command, Stdio};", "R-IO-07"],
    ['Command::new("git").spawn()?;', "R-IO-07"],
  ])("%s", (code, rule) => {
    expect(check(core, code)).toEqual([expect.stringContaining(rule)]);
  });

  test("the layers themselves, comments and clap are allowed", () => {
    expect(check("crates/moepie-core/src/fs_store.rs", "std::fs::write(p, b)?;")).toEqual([]);
    expect(check("crates/moepie-core/src/proc/unix.rs", 'Command::new("git");')).toEqual([]);
    expect(check(core, "// never std::fs::write here")).toEqual([]);
    expect(check(core, 'clap::Command::new("moepie");')).toEqual([]);
  });
});

describe("crate layers", () => {
  const pkg = (name: string, ...deps: string[]) => ({ name, dependencies: deps.map((d) => ({ name: d })) });

  test("the gateway may not reach the agents", () => {
    const packages = [pkg("moepie-agent"), pkg("moepie-gateway", "moepie-agent", "tokio")];
    expect(checkLayers(packages)).toEqual([expect.stringContaining("may not depend on moepie-agent")]);
  });

  test("only core can reach the Windows security adapter, including from tests", () => {
    const acl = "moepie-win-acl";
    expect(checkLayers([pkg(acl), pkg("moepie-core", acl)])).toEqual([]);
    for (const name of ["moepie-unit-tests", "moepie-server", "moepie-cli"]) {
      expect(checkLayers([pkg(acl), pkg(name, acl)])).toEqual([
        expect.stringContaining(`${name}: may not depend on ${acl}`),
      ]);
    }
    expect(checkLayers([pkg(acl, "moepie-core"), pkg("moepie-core")])).toHaveLength(1);
  });

  test("a new crate must be given a layer", () => {
    expect(checkLayers([pkg("moepie-extra")])).toEqual([expect.stringContaining("moepie-extra")]);
  });
});
