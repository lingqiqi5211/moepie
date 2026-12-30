import { expect, test } from "bun:test";
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { Sandbox } from "./hosts.ts";

const moduleUrl = pathToFileURL(resolve(import.meta.dir, "../../plugin-host/src/auth.ts")).href;
const before = { p: { uid: "old", extra: [1] }, "p#2": { uid: "other", extra: [2] } };
const original = Buffer.from(JSON.stringify(before) + "\r\n");

test("an init edit serializes before sending and submits just the changed slot", async () => {
  await using box = new Sandbox();
  writeFileSync(box.file, original);
  box.plugin("setter", `
    import {readAuth} from ${JSON.stringify(moduleUrl)};
    export default ({client,magpie}) => ({async config() {
      const snapshot = readAuth();
      snapshot['p#2'].extra.push('discarded');
      await client.auth.set({id:'p',body:{toJSON() {
        magpie.load('fixture',{serialized:1});
        return {...snapshot.p, uid:'fixture-private-new'};
      }}});
    }});`);
  const host = box.start();
  host.auth.paused = true;
  const save = await host.auth.until("saveAuth");
  expect(host.seen.at(-1)).toMatchObject({ type: "load", loads: { serialized: 1 } });
  expect(host.seen).toContainEqual({ v: "1", type: "progress", id: 1, index: 0, phase: "config", done: false });
  expect(save).toMatchObject({ id: 1, index: 0, kind: "set", change: {
    key: "p", expected: { p: JSON.stringify(before.p) }, body: '{"uid":"fixture-private-new","extra":[1]}', markers: {}, reconnect: false,
  } });
  expect(readFileSync(box.file)).toEqual(original);
  expect(existsSync(box.file + ".bak")).toBe(false);
  host.auth.finish(save);
  expect((await host.until("initialized")).plugins[0]?.ok).toBe(true);
  expect(box.read()).toEqual({ ...before, p: { ...before.p, uid: "fixture-private-new" } });
  expect(readFileSync(box.file + ".bak")).toEqual(original);
  host.send({ v: "1", id: 2, method: "shutdown" });
  await host.stopped();
});

test("read snapshots and rejected serialization leave damaged sign-ins untouched without sending a save", async () => {
  await using box = new Sandbox();
  const damaged = Buffer.from([0xff, 0x20]);
  writeFileSync(box.file, damaged);
  writeFileSync(box.file + ".bak", original);
  box.plugin("refusal", `
    import {readAuth} from ${JSON.stringify(moduleUrl)};
    export default async ({client,magpie}) => {
      const row = readAuth().p;
      row.extra.push(9);
      magpie.load('fixture',{fresh:readAuth().p.extra.length === 1 ? 1 : 0});
      try {
        await client.auth.set({id:'p',body:{toJSON() { throw new Error('fixture-private'); }}});
        magpie.load('fixture',{rejected:0});
      } catch (error) {
        magpie.load('fixture',{rejected: error.message === 'invalid_request' ? 1 : 0});
      }
      return {};
    };`);
  const host = await box.host();
  host.send({ v: "1", id: 2, method: "shutdown" });
  await host.stopped();
  expect(host.seen.flatMap(frame => frame.type === "load" ? [frame.loads] : [])).toEqual([{ fresh: 1 }, { rejected: 1 }]);
  expect(host.auth.seen).toEqual([]);
  expect(readFileSync(box.file)).toEqual(damaged);
  expect(readFileSync(box.file + ".bak")).toEqual(original);
  expect(existsSync(box.file + ".bad-peer")).toBe(false);
});

test("expiring an init plugin cancels its pending save while its sibling stays loaded", async () => {
  await using box = new Sandbox();
  box.plugin("setter", `export default async ({client}) => {
    await client.auth.set({id:'p',body:{type:'api',key:'fixture-private-expired'}});
    return {};
  };`);
  box.plugin("sibling", `export default () => ({auth:{provider:'sibling'}});`);
  const host = box.start();
  host.auth.paused = true;
  const save = await host.auth.until("saveAuth");
  expect(save).toMatchObject({ id: 1, index: 0, kind: "set" });
  host.send({ v: "1", id: 1, method: "expire", index: 0, phase: "import" });
  expect(await host.auth.until("cancelAuth")).toEqual({ v: "1", type: "cancelAuth", id: 1, serial: save.serial });
  expect((await host.until("initialized")).plugins).toEqual([
    { spec: "setter", ok: false, reason: "import timed out", provides: [] },
    { spec: "sibling", ok: true, reason: null, provides: ["sibling"] },
  ]);
  expect(existsSync(box.file)).toBe(false);
  expect(existsSync(box.file + ".bak")).toBe(false);
  host.send({ v: "1", id: 2, method: "shutdown" });
  await host.stopped();
});
