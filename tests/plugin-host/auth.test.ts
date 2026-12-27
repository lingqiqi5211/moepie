import { expect, test } from "bun:test";
import { mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

const moduleUrl = pathToFileURL(join(import.meta.dir, "../../plugin-host/src/auth.ts")).href;
const name = "plugin-auth.json";
const old = { old: { type: "api", key: "fixture" } };
const saved = Buffer.from(JSON.stringify(old) + "\r\n");
const damaged = Buffer.from([0xff, 0xfe, 0, 0x7b, 0xc0, 0x41]);
const added = { type: "api", key: "fixture-2" };

// The host binds its auth path at module initialization. Give each writer a fresh cwd.
function write(primary?: Buffer, backup?: Buffer, change: { id: string; body?: object } = { id: "added", body: added }) {
  const cwd = mkdtempSync(join(tmpdir(), "plugin-auth-"));
  try {
    if (primary) writeFileSync(join(cwd, name), primary);
    if (backup) writeFileSync(join(cwd, name + ".bak"), backup);
    const result = Bun.spawnSync([process.execPath, "--no-install", "-e", `
      const {changeAuth} = await import(${JSON.stringify(moduleUrl)});
      const { id, body } = ${JSON.stringify(change)};
      try { changeAuth(id, body); }
      catch (error) { process.exit(error.message === "Cannot read saved sign-ins" ? 2 : 3); }
    `], {
      cwd, timeout: 4000, env: {
        HOME: cwd, USERPROFILE: cwd, TMPDIR: cwd, TMP: cwd, TEMP: cwd, XDG_CONFIG_HOME: cwd,
        SystemRoot: process.env.SystemRoot, BUN_DISABLE_TELEMETRY: "1",
      },
    });
    const files = readdirSync(cwd);
    expect(files).not.toContain(name + ".lock");
    expect(files.some((path) => path.endsWith(".tmp"))).toBe(false);
    return {
      code: result.exitCode,
      primary: readFileSync(join(cwd, name)),
      backup: files.includes(name + ".bak") ? readFileSync(join(cwd, name + ".bak")) : undefined,
      bad: files.filter((file) => file.startsWith(name + ".bad-")).map((file) => readFileSync(join(cwd, file))),
    };
  } finally {
    rmSync(cwd, { recursive: true, force: true, maxRetries: 20 });
  }
}

test("a missing sign-in file leaves its last good backup alone without reviving old accounts", () => {
  const result = write(undefined, saved);
  expect(result.code).toBe(0);
  expect(JSON.parse(result.primary.toString())).toEqual({ added });
  expect(result.backup).toEqual(saved);
  expect(result.bad).toEqual([]);
});

test("the first sign-in creates no synthetic backup", () => {
  const first = write();
  expect(first.code).toBe(0);
  expect(JSON.parse(first.primary.toString())).toEqual({ added });
  expect(first.backup).toBeUndefined();
});

test("changing a healthy sign-in file backs up the original bytes", () => {
  const next = write(saved);
  expect(next.code).toBe(0);
  expect(JSON.parse(next.primary.toString())).toEqual({ ...old, added });
  expect(next.backup).toEqual(saved);
});

test("recovering sign-ins preserves the damaged file byte for byte even with invalid UTF-8", () => {
  const result = write(damaged, saved);
  expect(result.code).toBe(0);
  expect(JSON.parse(result.primary.toString())).toEqual({ ...old, added });
  expect(result.backup).toEqual(saved);
  expect(result.bad).toEqual([damaged]);
});

test("two unreadable sign-in files block the write and stay untouched", () => {
  const backup = Buffer.from("[]");
  expect(write(damaged, backup)).toEqual({ code: 2, primary: damaged, backup, bad: [] });
});

test("a missing backup after damage reports the same path-free error", () => {
  expect(write(damaged)).toEqual({ code: 2, primary: damaged, backup: undefined, bad: [] });
});

const brokenValue = Buffer.concat([Buffer.from('{"other":{"key":"'), Buffer.from([0xff]), Buffer.from('"}}')]);

test("an invalid byte inside a JSON string cannot replace a healthy backup", () => {
  const result = write(brokenValue, saved);
  expect(result.code).toBe(0);
  expect(result.backup).toEqual(saved);
  expect(result.bad).toEqual([brokenValue]);
  expect(JSON.parse(result.primary.toString())).toEqual({ ...old, added });
});

test("invalid UTF-8 in the only backup cannot be used to repair the primary", () => {
  expect(write(damaged, brokenValue)).toEqual({ code: 2, primary: damaged, backup: brokenValue, bad: [] });
});

for (const change of [{ id: "old", body: old.old }, { id: "absent" }]) {
  test(`a no-op for ${change.id} still repairs a damaged primary from backup`, () => {
    const result = write(damaged, saved, change);
    expect(result.code).toBe(0);
    expect(result.bad).toEqual([damaged]);
    expect(result.backup).toEqual(saved);
    expect(JSON.parse(result.primary.toString())).toEqual(old);
  });
}

test("an unchanged, healthy sign-in is a byte-for-byte no-op", () => {
  const result = write(saved, undefined, { id: "old", body: old.old });
  expect(result).toEqual({ code: 0, primary: saved, backup: undefined, bad: [] });
});

test("only own properties count as saved sign-ins", () => {
  const result = write(saved, undefined, { id: "__proto__", body: {} });
  expect(result.code).toBe(0);
  expect(Object.hasOwn(JSON.parse(result.primary.toString()), "__proto__")).toBe(true);
  expect(result.backup).toEqual(saved);
});
