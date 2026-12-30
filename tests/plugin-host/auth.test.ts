import { expect, test } from "bun:test";
import { existsSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { Sandbox } from "./hosts.ts";

const old = { old: { type: "api", key: "fixture-private-old" } };
const saved = Buffer.from(JSON.stringify(old) + "\r\n");
const damaged = Buffer.from([0xff, 0xfe, 0, 0x7b, 0xc0, 0x41]);
const added = { type: "api", key: "fixture-private-added" };
const brokenValue = Buffer.concat([Buffer.from('{"other":{"key":"'), Buffer.from([0xff]), Buffer.from('"}}')]);

async function initialize(primary?: Buffer, backup?: Buffer, change: { id: string; body?: object } = { id: "added", body: added }) {
  await using box = new Sandbox();
  if (primary) writeFileSync(box.file, primary);
  if (backup) writeFileSync(box.file + ".bak", backup);
  box.plugin("setter", `export default async ({client,magpie}) => {
    const edit = ${JSON.stringify(change)};
    try {
      if (edit.body) await client.auth.set(edit);
      else await client.auth.remove(edit);
      magpie.load('fixture',{saved:1});
    } catch (error) {
      magpie.load('fixture',{readFailed: error.message === 'Cannot read saved sign-ins' ? 1 : 0});
    }
    return {};
  };`);
  const host = await box.host();
  host.send({ v: "1", id: 2, method: "shutdown" });
  await host.stopped();
  const names = readdirSync(box.dir);
  expect(names).not.toContain("plugin-auth.json.lock");
  expect(names.some(path => path.endsWith(".tmp"))).toBe(false);
  return {
    loads: host.seen.flatMap(f => f.type === "load" ? [f.loads] : []),
    requests: host.auth.seen,
    primary: existsSync(box.file) ? readFileSync(box.file) : undefined,
    backup: existsSync(box.file + ".bak") ? readFileSync(box.file + ".bak") : undefined,
    bad: names.filter(name => name.startsWith("plugin-auth.json.bad-")).map(name => readFileSync(resolve(box.dir, name))),
  };
}

function expectEdit(result: Awaited<ReturnType<typeof initialize>>, key: string, expected: string | null) {
  expect(result.loads).toEqual([{ saved: 1 }]);
  expect(result.requests).toEqual([expect.objectContaining({ kind: "set", id: 1, index: 0, change: expect.objectContaining({
    key, expected: { [key]: expected },
  }) })]);
}

for (const backup of [undefined, saved]) {
  test(`initialization with a missing primary and ${backup ? "a stale" : "no"} backup starts empty`, async () => {
    const result = await initialize(undefined, backup);
    expectEdit(result, "added", null);
    expect(JSON.parse(result.primary!.toString())).toEqual({ added });
    expect(result.backup).toEqual(backup);
    expect(result.bad).toEqual([]);
  });
}

test("an init set preserves another sign-in and its original backup bytes", async () => {
  const result = await initialize(saved);
  expectEdit(result, "added", null);
  expect(JSON.parse(result.primary!.toString())).toEqual({ ...old, added });
  expect(result.backup).toEqual(saved);
});

for (const invalid of [damaged, brokenValue]) {
  test(`an init set uses the valid backup when the primary has ${invalid === damaged ? "an invalid header" : "an invalid string byte"}`, async () => {
    const result = await initialize(invalid, saved, { id: "old", body: added });
    expectEdit(result, "old", JSON.stringify(old.old));
    expect(JSON.parse(result.primary!.toString())).toEqual({ old: added });
    expect(result.backup).toEqual(saved);
    expect(result.bad).toEqual([invalid]);
  });
}

for (const [caseName, backup] of [["an array backup", Buffer.from("[]")], ["a missing backup", undefined], ["an invalid UTF-8 backup", brokenValue]] as const) {
  test(`damaged sign-ins with ${caseName} report a path-free read failure and submit no save`, async () => {
    const result = await initialize(damaged, backup);
    expect(result).toEqual({ loads: [{ readFailed: 1 }], requests: [], primary: damaged, backup, bad: [] });
  });
}

for (const change of [{ id: "old", body: old.old }, { id: "absent" }]) {
  test(`a no-op for ${change.id} still submits repair of a damaged primary`, async () => {
    const result = await initialize(damaged, saved, change);
    expectEdit(result, change.id, change.body ? JSON.stringify(change.body) : null);
    expect(result.bad).toEqual([damaged]);
    expect(result.backup).toEqual(saved);
    expect(JSON.parse(result.primary!.toString())).toEqual(old);
  });
}

test("an unchanged, healthy sign-in is a byte-for-byte no-op", async () => {
  const result = await initialize(saved, undefined, { id: "old", body: old.old });
  expect(result.loads).toEqual([{ saved: 1 }]);
  expect(result.primary).toEqual(saved);
  expect(result.backup).toBeUndefined();
  expect(result.bad).toEqual([]);
});

test("only own properties count as saved sign-ins", async () => {
  const result = await initialize(saved, undefined, { id: "__proto__", body: {} });
  expectEdit(result, "__proto__", null);
  expect(Object.hasOwn(JSON.parse(result.primary!.toString()), "__proto__")).toBe(true);
  expect(result.backup).toEqual(saved);
});
