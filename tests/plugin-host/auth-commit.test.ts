import { expect, test } from "bun:test";
import { createHash } from "node:crypto";
import { readFileSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { Sandbox } from "./hosts.ts";
import { lockRenew } from "../../plugin-host/src/renew-lock.ts";

const original = { local: { type: "oauth", accountId: "local", access: "fixture-private-old", refresh: "fixture-private-refresh", expires: 1 } };

type Host = Awaited<ReturnType<Sandbox["host"]>>;
async function pong(host: Host, id: number) {
  host.send({ v: "1", id, method: "ping" });
  const wait = Promise.withResolvers<undefined>();
  const timer = setTimeout(() => wait.resolve(undefined), 1200);
  try {
    expect((await Promise.race([host.until("pong"), wait.promise]))?.type).toBe("pong");
  } finally { clearTimeout(timer); }
}

test("a renewal reserves its save before shutdown and submits the result during shutdown", async () => {
  await using box = new Sandbox();
  box.save(original);
  box.plugin("probe", `export default ({magpie}) => ({
    provider:{id:'probe',models(){return {demo:{}};}},
    auth:{provider:'probe',loader(){return {baseURL:'https://fixture.invalid',fetch(_url,init) {
      magpie.load('probe',{started:1});
      init.signal.addEventListener('abort',()=>magpie.load('probe',{stopped:1}));
      return new Promise(()=>{});
    }}}},
  });`);
  box.plugin("local", `import {existsSync} from 'node:fs';
    export default ({magpie}) => ({auth:{provider:'local', async refresh() {
      magpie.load('local',{started:1});
      while (!existsSync('release')) await Bun.sleep(5);
      magpie.load('local',{writing:1});
      return {access:'fixture-private-updated',expires:4102444800000};
    }}});`);
  const host = await box.host();
  host.auth.paused = true;
  host.send({ v: "1", id: 2, method: "fetch", window: 524288, params: {
    provider: "probe", account: "", proxy: "direct", model: "demo", path: "/chat", method: "POST", headers: {}, session: "",
  } });
  expect(await host.until("load")).toMatchObject({ provider: "probe", loads: { started: 1 } });
  host.send({ v: "1", id: 3, method: "providers" });
  expect((await host.until("renewing")).count).toBe(1);
  const ticket = await host.auth.until("reserveAuth");
  expect(await host.until("load")).toMatchObject({ provider: "local", loads: { started: 1 } });
  await pong(host, 4);
  expect(ticket).toEqual({ v: "1", type: "reserveAuth", id: 3, ticket: expect.any(Number), key: "local" });
  expect(host.auth.seen).toEqual([ticket]);
  expect(box.read()).toEqual(original);
  host.send({ v: "1", id: 5, method: "shutdown" });
  expect(await host.until("load")).toMatchObject({ provider: "probe", loads: { stopped: 1 } });
  writeFileSync(resolve(box.dir, "release"), "");
  const save = await host.auth.until("saveAuth");
  const hash = createHash("sha256").update("local").digest("hex").slice(0, 16);
  expect(save).toMatchObject({ id: 3, ticket: ticket.ticket, kind: "renew", change: {
    expected: { local: JSON.stringify(original.local) },
    markers: { local: readFileSync(`${box.file}.renew-${hash}.lock`, "utf8") }, reconnect: false,
  } });
  expect(box.read()).toEqual(original);
  expect(host.seen.some(f => f.type === "stopped")).toBe(false);
  host.auth.finish(save);
  expect((await host.until("renewing")).count).toBe(0);
  await host.stopped();
  expect(host.auth.seen).toEqual([ticket, save, { v: "1", type: "releaseAuth", id: 3, ticket: ticket.ticket }]);
  expect(box.read().local).toMatchObject({ access: "fixture-private-updated", expires: 4102444800000 });
  expect(box.read(".bak")).toEqual(original);
  expect(host.seen.flatMap(f => f.type === "renewing" ? [f.count] : [])).toEqual([1, 0]);
});

test("a scoped client auth write keeps controls responsive until the admitted save completes", async () => {
  await using box = new Sandbox();
  const before = { local: { type: "api", key: "fixture-private-old" }, foreign: { untouched: true } };
  box.save(before);
  box.plugin("local", `export default ({client,magpie}) => ({
    provider:{id:'local',models(){return {demo:{}};}},
    auth:{provider:'local',methods:[{type:'api'}], loader() {
      return {baseURL:'https://fixture.invalid', async fetch() {
        magpie.load('local',{writing:1});
        const set = key => client.auth.set({id:'local',body:{type:'api',key}});
        await Promise.all([set('fixture-private-middle'), set('fixture-private-updated')]);
        return new Response('saved');
      }};
    }} });`);
  const host = await box.host();
  host.send({ v: "1", id: 2, method: "providers" });
  const { binding, key: account } = (await host.until("providers")).providers[0]!.accounts[0]!;
  host.auth.paused = true;
  host.send({ v: "1", id: 3, method: "fetch", window: 524288, params: {
    provider: "local", account, binding, proxy: "direct", model: "demo", path: "/chat", method: "POST", headers: {}, session: "",
  } });
  expect((await host.until("load")).loads.writing).toBe(1);
  const first = await host.auth.until("saveAuth");
  expect(first).toMatchObject({ id: 3, binding, ticket: expect.any(Number), kind: "set", change: {
    key: "local", expected: { local: JSON.stringify(before.local) }, body: '{"type":"api","key":"fixture-private-middle"}',
  } });
  await pong(host, 4);
  expect(box.read()).toEqual(before);
  expect(host.auth.seen.filter(f => f.type === "saveAuth")).toEqual([first]);
  host.send({ v: "1", id: 5, method: "shutdown" });
  host.auth.finish(first);
  const second = await host.auth.until("saveAuth", host.auth.seen.indexOf(first) + 1);
  expect(second).toMatchObject({ id: 3, binding, ticket: expect.any(Number), kind: "set", change: {
    key: "local", expected: { local: '{"type":"api","key":"fixture-private-middle"}' },
  } });
  expect(second.serial).toBeGreaterThan(first.serial);
  if (first.ticket === undefined || second.ticket === undefined) throw new Error("A scoped write needs a reservation");
  expect(second.ticket).not.toBe(first.ticket);
  host.auth.finish(second);
  await host.stopped();
  expect(host.auth.seen.filter(f => f.type === "releaseAuth").map(f => f.ticket)).toEqual([first.ticket, second.ticket]);
  expect(box.read()).toEqual({ ...before, local: { type: "api", key: "fixture-private-updated" } });
  expect(box.read(".bak")).toEqual({ ...before, local: { type: "api", key: "fixture-private-middle" } });
});

test("an expired renewal uses a read-only check and a replaced marker blocks the lapse notice", async () => {
  await using box = new Sandbox();
  box.save(original);
  box.plugin("local", `export default () => ({auth:{provider:'local',refresh() {
    throw Object.assign(new Error('fixture-private-rejected'),{signIn:'expired'});
  }}});`);
  const host = await box.host();
  host.auth.paused = true;
  host.send({ v: "1", id: 2, method: "providers" });
  const check = await host.auth.until("saveAuth");
  const hash = createHash("sha256").update("local").digest("hex").slice(0, 16);
  const marker = `${box.file}.renew-${hash}.lock`;
  expect(check).toMatchObject({ id: 2, kind: "check", ticket: expect.any(Number), change: {
    key: "local", expected: { local: JSON.stringify(original.local) }, markers: { local: readFileSync(marker, "utf8") },
    reconnect: false,
  } });
  expect(check.change).not.toHaveProperty("body");
  writeFileSync(marker, JSON.stringify({ pid: process.pid, n: "replacement", at: Date.now() }));
  host.auth.finish(check);
  await host.until("providers");
  host.send({ v: "1", id: 3, method: "shutdown" });
  await host.stopped();
  expect(host.auth.seen.filter(f => f.type === "saveAuth")).toEqual([check]);
  expect(host.seen.some(f => f.type === "signIn" || f.type === "auth")).toBe(false);
  expect(box.read()).toEqual(original);
});

test("waiting for another host's renewal cannot spend a save grant", async () => {
  await using box = new Sandbox();
  box.save(original);
  box.plugin("local", `export default () => ({auth:{provider:'local',refresh() {
    return {access:'fixture-private-updated',expires:4102444800000};
  }}});`);
  const host = await box.host();
  const held = await lockRenew(box.file, "local");
  try {
    host.send({ v: "1", id: 2, method: "providers" });
    expect((await host.until("renewing")).count).toBe(1);
    await pong(host, 3);
    expect(host.auth.seen).toHaveLength(0);
    expect(box.read()).toEqual(original);
  } finally { held.release(); }
  await host.until("providers");
  host.send({ v: "1", id: 4, method: "shutdown" });
  await host.stopped();
  expect(host.auth.seen.map(f => f.type)).toEqual(["reserveAuth", "saveAuth", "releaseAuth"]);
  expect(box.read().local).toMatchObject({ access: "fixture-private-updated" });
});

for (const stage of ["waiting for the marker", "waiting for a grant"] as const) {
  test(`a cancelled leader leaves the next renewal waiter eligible while ${stage}`, async () => {
    await using box = new Sandbox();
    box.save(original);
    box.plugin("local", `export default ({magpie}) => ({auth:{provider:'local',refresh() {
      magpie.load('local',{exchange:1});
      return {access:'fixture-private-updated',expires:4102444800000};
    }}});`);
    const host = await box.host();
    const held = await lockRenew(box.file, "local");
    host.auth.pauseReservations = stage === "waiting for a grant";
    try {
      host.send({ v: "1", id: 2, method: "providers" });
      expect((await host.until("renewing")).count).toBe(1);
      host.send({ v: "1", id: 3, method: "providers" });
      host.send({ v: "1", id: 4, method: "providers" });
      await pong(host, 5);
      expect(host.auth.seen).toHaveLength(0);
      if (host.auth.pauseReservations) {
        held.release();
        const first = await host.auth.until("reserveAuth");
        expect(first.id).toBe(2);
        host.send({ v: "1", id: 2, method: "abort" });
        await pong(host, 6);
        host.auth.pauseReservations = false;
        host.auth.grant(first, false);
      } else {
        host.send({ v: "1", id: 2, method: "abort" });
        await pong(host, 6);
      }
    } finally { held.release(); }
    const replies = [await host.until("providers", "error"), await host.until("providers", "error")];
    expect(replies.map(r => [r.id, r.type]).sort()).toEqual([[3, "providers"], [4, "providers"]]);
    host.send({ v: "1", id: 7, method: "shutdown" });
    await host.stopped();
    const offered = host.auth.seen.filter(f => f.type === "reserveAuth");
    const saved = host.auth.seen.filter(f => f.type === "saveAuth");
    expect(offered.map(f => f.id)).toEqual(stage === "waiting for a grant" ? [2, 3] : [3]);
    expect(saved).toHaveLength(1);
    expect(saved[0]).toMatchObject({ id: 3, kind: "renew", ticket: offered.at(-1)!.ticket });
    expect(host.auth.seen.filter(f => f.type === "releaseAuth").map(f => f.ticket)).toEqual(offered.map(f => f.ticket));
    expect(host.seen.flatMap(f => f.type === "load" ? [f.loads] : [])).toEqual([{ exchange: 1 }]);
    expect(box.read().local).toMatchObject({ access: "fixture-private-updated" });
    expect(box.read(".bak")).toEqual(original);
  });
}

test("a withheld or refused reservation cannot reach the vendor", async () => {
  await using box = new Sandbox();
  box.save(original);
  box.plugin("local", `export default ({magpie}) => ({auth:{provider:'local',refresh() {
    magpie.load('local',{exchange:1});
    return {access:'fixture-private-updated',expires:4102444800000};
  }}});`);
  const host = await box.host();
  host.auth.pauseReservations = true;
  host.send({ v: "1", id: 2, method: "providers" });
  const reserve = await host.auth.until("reserveAuth");
  await pong(host, 3);
  expect(host.seen.some(f => f.type === "load")).toBe(false);
  host.auth.grant(reserve, false);
  expect(await host.until("error")).toMatchObject({ id: 2, code: "cancelled" });
  host.send({ v: "1", id: 4, method: "shutdown" });
  await host.stopped();
  expect(host.seen.some(f => f.type === "load")).toBe(false);
  expect(host.auth.seen.map(f => f.type)).toEqual(["reserveAuth", "releaseAuth"]);
  expect(box.read()).toEqual(original);
});

test("a denied ordinary set that never observes call completion logs one late rejection", async () => {
  await using box = new Sandbox();
  box.save(original);
  box.plugin("local", `export default ({client}) => ({
    provider:{id:'local',models(){return {demo:{}};}},
    auth:{provider:'local',loader(get){return {baseURL:'https://fixture.invalid', async fetch() {
      const old = await get();
      try {
        await client.auth.set({id:'local',body:{...old,access:'fixture-private-next',refresh:'fixture-private-rot'}});
        return new Response('saved');
      } catch (e) {
        return new Response(String(e?.code ?? 'err'), {status: 409});
      }
    }};}} });`);
  const host = await box.host();
  host.send({ v: "1", id: 2, method: "providers" });
  const { binding, key: account } = (await host.until("providers")).providers[0]!.accounts[0]!;
  host.auth.pauseReservations = true;
  host.send({ v: "1", id: 3, method: "fetch", window: 524288, params: {
    provider: "local", account, binding, proxy: "direct", model: "demo", path: "/chat", method: "GET", headers: {}, session: "",
  } });
  const reserve = await host.auth.until("reserveAuth");
  host.auth.grant(reserve, false);
  expect(await host.until("head")).toMatchObject({ id: 3, status: 409 });
  await host.until("end");
  host.send({ v: "1", id: 4, method: "shutdown" });
  await host.stopped();
  const lines = (await host.stderr()).trim().split(/\r?\n/).filter(l => l.startsWith("plugin_auth_late_"));
  expect(lines).toEqual(["plugin_auth_late_rejected"]);
  expect(box.read()).toEqual(original);
});

for (const status of ["busy", "unknown"] as const) {
  test(`a renewal with ${status} receipts ${status === "busy" ? "retries the same result once" : "does not retry"}`, async () => {
    await using box = new Sandbox();
    box.save(original);
    box.plugin("local", `export default ({magpie}) => ({auth:{provider:'local',refresh() {
      magpie.load('local',{exchange:1});
      return {access:'fixture-private-updated',expires:4102444800000};
    }}});`);
    const host = await box.host();
    host.auth.paused = true;
    host.send({ v: "1", id: 2, method: "providers" });
    const first = await host.auth.until("saveAuth");
    host.auth.finish(first, status);
    const saves = [first];
    if (status === "busy") {
      const second = await host.auth.until("saveAuth", host.auth.seen.indexOf(first) + 1);
      expect(second).toEqual({ ...first, serial: first.serial + 1 });
      saves.push(second);
      host.auth.finish(second, status);
    }
    expect(await host.until("error")).toMatchObject({ id: 2, code: `auth_${status}`, reason: null });
    host.send({ v: "1", id: 3, method: "shutdown" });
    await host.stopped();
    expect(host.seen.flatMap(f => f.type === "load" ? [f.loads] : [])).toEqual([{ exchange: 1 }]);
    expect(host.auth.seen.filter(f => f.type === "saveAuth")).toEqual(saves);
    expect(host.seen.some(f => f.type === "auth" || f.type === "signIn")).toBe(false);
    expect(box.read()).toEqual(original);
  });
}

test("an auth receipt completes while the other 191 ordinary calls are pending", async () => {
  await using box = new Sandbox();
  box.save({ local: { type: "api", key: "fixture-private-old" } });
  box.plugin("local", `export default ({magpie}) => ({auth:{provider:'local',methods:[{type:'api'}],checkin() {
    magpie.load('local',{waiting:1});
    return new Promise(()=>{});
  }}});`);
  const host = await box.host();
  host.send({ v: "1", id: 2, method: "providers" });
  const { binding } = (await host.until("providers")).providers[0]!.accounts[0]!;
  const params = { provider: "local", account: "local", binding, proxy: "direct" };
  let id = 3;
  // Uploads stay open before reaching the provider. Quota hooks signal when admitted.
  for (let i = 0; i < 128; i++) host.send({ v: "1", id: id++, method: "fetch", window: 524288, bodyBytes: 1,
    params: { ...params, model: "demo", path: "/chat", method: "POST", headers: {}, session: "" },
  });
  for (let i = 0; i < 63; i++) host.send({ v: "1", id: id++, method: "checkin", params });
  for (let i = 0; i < 63; i++) expect((await host.until("load")).loads).toEqual({ waiting: 1 });
  host.auth.paused = true;
  const logout = id++;
  host.send({ v: "1", id: logout, method: "signOut", params });
  const save = await host.auth.until("saveAuth");
  expect(save).toMatchObject({ id: logout, kind: "logout" });
  host.auth.finish(save);
  expect((await host.until("ack")).id).toBe(logout);
  expect(host.seen.some(f => f.type === "end" || f.type === "checkin")).toBe(false);
  expect(box.read()).toEqual({});
  host.send({ v: "1", id, method: "shutdown" });
  await host.stopped();
}, 10000);
