import { expect, test } from "bun:test";
import { existsSync, readFileSync, readdirSync, statSync, unlinkSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { Sandbox } from "./hosts.ts";

const plugin = `import {appendFileSync, existsSync} from 'node:fs';
export default ({magpie}) => ({
  provider: { id: 'local', models: async (_, {auth}) => ({[auth?.access === 'fixture-private-new' ? 'updated' : 'original']: {}}) },
  auth: {provider:'local', async refresh(copy, id) {
    if (id !== 'local' || magpie.account(id) !== 'local#b') throw new Error('fixture-private');
    copy.unknown.nested[0] = 9;
    appendFileSync('exchanges','1');
    magpie.load('local', { inside: 1 });
    const attempts = existsSync('slow') ? 2000 : 600;
    for (let i = 0; i < attempts && !existsSync('release'); i++) await Bun.sleep(10);
    if (existsSync('refuse')) throw Object.assign(new Error('fixture-private'), {signIn:'expired'});
    if (!existsSync('release')) throw new Error('fixture-private');
    return {access:'fixture-private-new', refresh:'fixture-private-rotated', expires:4102444800000};
  }},
})`;
const slot = "local#b";
const other = { type: "api", key: "fixture-private-other", custom: { old: true } };
const original = { type: "oauth", uid: "first", accountId: "demo", refresh: "fixture-private-seed", access: "fixture-private-old",
  expires: 1, unknown: { nested: [1, 2] } };
const initial = { foreign: other, [slot]: original, unknown: [1, "preserve"] };
const rotated = { ...original, access: "fixture-private-new", refresh: "fixture-private-rotated", expires: 4102444800000 };
const list = { v: "1", method: "providers", id: 2 } as const;
const stop = { v: "1", method: "shutdown", id: 3 } as const;

const reconnectPlugin = `import { appendFileSync, existsSync } from 'node:fs';
  export default ({magpie}) => ({
    provider:{id:'local',models:(_, {auth}) => ({[auth?.access?.endsWith('-new') ? 'updated' : 'original']: {}})},
    auth:{provider:'local',same:(a,b) => a.accountId === b.accountId,
      methods:[{type:'oauth',prompts:[{type:'text',key:'name',message:'Name'}],
        authorize({name}) {return {method:'auto', callback:()=>({type:'success',
        accountId:name,access:'fixture-private-old',refresh:'fixture-private-seed',expires:1})};}}],
      async usage(get) { await get(); return {user:'fixture'}; },
      async refresh(auth) {
        const other = auth.accountId === 'other';
        if (other && !existsSync('multi')) return;
        appendFileSync(other ? 'other-exchanges' : 'reconnect-exchanges','1');
        const failure = existsSync('refuse') ? 'expired' : existsSync('temporary') ? 'temporary' : '';
        const suffix = other ? '-other' : '';
        if (existsSync('hold' + suffix)) {
          magpie.load('local',{inside:1});
          for (let i = 0; i < 500 && !existsSync('release' + suffix); i++) await Bun.sleep(10);
          if (!existsSync('release' + suffix)) throw new Error('fixture-private-not-released');
        }
        if (failure) throw Object.assign(new Error('fixture-private-refusal'),{signIn:failure});
        return {access:other ? 'fixture-private-other-new' : 'fixture-private-new',
          refresh:other ? 'fixture-private-other-rotated' : 'fixture-private-rotated',expires:4102444800000};
      }
    },
  });`;

async function reconnectHost(s: Sandbox) {
  const host = await s.host(14_000);
  let id = 1;
  const inventory = async () => {
    host.send({ ...list, id: ++id, inventory: true });
    return (await host.until("providers")).providers[0]!.accounts;
  };
  const prepare = async (name: string) => {
    const seat = (await inventory()).find(row => row.accountId === name);
    host.send({ v: "1", id: ++id, method: "authorize", params: { provider: "local", index: 0,
      account: seat?.key ?? "", binding: seat?.binding ?? "", inputs: { name }, proxy: "direct" } });
    const challenge = await host.until("challenge");
    host.send({ v: "1", id: ++id, method: "callback", handle: challenge.handle, reply: "auto" });
    return (await host.until("prepared")).handle;
  };
  const commit = (handle: string) => {
    host.send({ v: "1", id: ++id, method: "commitLogin", handle });
    return id;
  };
  return {
    host, inventory, prepare, commit,
    async login(name: string) {
      commit(await prepare(name));
      return (await host.until("saved")).account;
    },
    async usage(name: string) {
      const seat = (await inventory()).find(row => row.key === name || row.accountId === name)!;
      host.send({ v: "1", id: ++id, method: "usage", params: {
        provider: "local", account: seat.key, binding: seat.binding, proxy: "direct",
      } });
    },
    abort(call: number) { host.send({ v: "1", method: "abort", id: call }); },
    retire() { host.send({ v: "1", method: "retireLogins", id: ++id }); },
    async ping() {
      host.send({ v: "1", method: "ping", id: ++id });
      await host.until("pong");
    },
    list() { host.send({ ...list, id: ++id }); },
    async stop() { host.send({ ...stop, id: ++id }); await host.stopped(); },
  };
}

async function sameBytesLogin(s: Sandbox, host: Awaited<ReturnType<typeof reconnectHost>>, name: string) {
  const bytes = readFileSync(s.file);
  const before = statSync(s.file, { bigint: true });
  const old = (await host.inventory()).find(seat => seat.accountId === name)!;
  expect(await host.login(name)).toBe(old.key);
  const current = (await host.inventory()).find(seat => seat.accountId === name)!;
  expect(current.seat).toBe(old.seat);
  expect(current.binding).not.toBe(old.binding);
  expect(readFileSync(s.file)).toEqual(bytes);
  expect(statSync(s.file, { bigint: true }).mtimeNs).toBeGreaterThan(before.mtimeNs);
}

function flag(s: Sandbox, name: string) { writeFileSync(resolve(s.dir, name), "1"); }
function clear(s: Sandbox, name: string) { unlinkSync(resolve(s.dir, name)); }
function reconnectExchanges(s: Sandbox) { return readFileSync(resolve(s.dir, "reconnect-exchanges"), "utf8"); }

for (const failure of ["refuse", "temporary"]) {
  for (const peer of [false, true]) test(`same-byte ${peer ? "peer" : "local"} re-login clears ${failure} renewal suppression`, async () => {
    await using s = new Sandbox();
    s.plugin("reconnect", reconnectPlugin);
    const owner = await reconnectHost(s);
    await owner.login("main");
    await owner.login("other");
    flag(s, failure);
    owner.list();
    await owner.host.until("providers");
    const prior = owner.host.seen.filter(frame => frame.type === "signIn" && frame.said === "expired");
    expect(prior).toHaveLength(failure === "refuse" ? 1 : 0);
    await sameBytesLogin(s, owner, "other");
    owner.list();
    await owner.host.until("providers");
    expect(reconnectExchanges(s)).toBe("1");

    const writer = peer ? await reconnectHost(s) : owner;
    await sameBytesLogin(s, writer, "main");
    clear(s, failure);
    owner.list();
    const answer = await owner.host.until("providers");
    expect(reconnectExchanges(s)).toBe("11");
    expect(answer.providers[0]!.accounts.find(a => a.accountId === "main")?.models).toEqual(["updated"]);
    await owner.stop();
    if (peer) await writer.stop();
    unlocked(s);
  });
}

for (const refuse of [false, true]) test(`peer same-byte re-login rejects a late renewal ${refuse ? "refusal" : "success"}`, async () => {
  await using s = new Sandbox();
  s.plugin("reconnect", reconnectPlugin);
  const owner = await reconnectHost(s);
  await owner.login("main");
  const writer = await reconnectHost(s);
  flag(s, "hold");
  if (refuse) flag(s, "refuse");
  owner.list();
  expect((await owner.host.until("load")).loads.inside).toBe(1);
  const [marker] = readdirSync(s.dir).filter(name => name.includes(".renew-"));
  const lease = resolve(s.dir, marker!);
  const oldMarker = JSON.parse(readFileSync(lease, "utf8"));
  writeFileSync(lease, JSON.stringify({ ...oldMarker, at: Date.now() - 61_000 }));
  await sameBytesLogin(s, writer, "main");
  const signedIn = readFileSync(s.file);
  flag(s, "release");
  await owner.host.until("providers");
  expect(readFileSync(s.file)).toEqual(signedIn);
  expect(owner.host.seen.some(frame => frame.type === "signIn")).toBe(false);
  expect(reconnectExchanges(s)).toBe("1");

  if (refuse) clear(s, "refuse");
  clear(s, "hold");
  owner.list();
  const answer = await owner.host.until("providers");
  expect(reconnectExchanges(s)).toBe("11");
  expect(answer.providers[0]?.models.map(model => model.id)).toEqual(["updated"]);
  await owner.stop();
  await writer.stop();
  unlocked(s);
});

test("two hosts renew different slots and persist both rotated credentials", async () => {
  await using s = new Sandbox();
  s.plugin("reconnect", reconnectPlugin);
  const first = await reconnectHost(s);
  const main = await first.login("main"), other = await first.login("other");
  const second = await reconnectHost(s);
  flag(s, "multi");
  flag(s, "hold");
  flag(s, "hold-other");
  await first.usage("main");
  expect((await first.host.until("load")).loads.inside).toBe(1);
  await second.usage("other");
  expect((await second.host.until("load")).loads.inside).toBe(1);
  flag(s, "release");
  expect((await first.host.until("usage")).reading.user).toBe("fixture");
  expect(s.read()[main].access).toBe("fixture-private-new");
  expect(s.read()[other].access).toBe("fixture-private-old");
  flag(s, "release-other");
  expect((await second.host.until("usage")).reading.user).toBe("fixture");
  expect(s.read()[main].refresh).toBe("fixture-private-rotated");
  expect(s.read()[other].refresh).toBe("fixture-private-other-rotated");
  expect(reconnectExchanges(s)).toBe("1");
  expect(readFileSync(resolve(s.dir, "other-exchanges"), "utf8")).toBe("1");
  await first.stop();
  await second.stop();
  unlocked(s);
});

test("a refusal after an unverified peer rotation cannot suppress a new exchange", async () => {
  await using s = new Sandbox();
  s.plugin("reconnect", reconnectPlugin);
  const first = await reconnectHost(s);
  const main = await first.login("main"), other = await first.login("other");
  const second = await reconnectHost(s);
  flag(s, "multi");
  flag(s, "hold");
  flag(s, "refuse");
  await first.usage("main");
  await first.host.until("load");
  clear(s, "refuse");
  await second.usage("other");
  await second.host.until("usage");
  const afterPeer = readFileSync(s.file);
  expect(s.read()[other].refresh).toBe("fixture-private-other-rotated");
  expect(s.read()[main].refresh).toBe("fixture-private-seed");
  flag(s, "release");
  await first.host.until("usage");
  expect(readFileSync(s.file)).toEqual(afterPeer);
  expect(first.host.seen.some(frame => frame.type === "signIn")).toBe(false);
  expect(reconnectExchanges(s)).toBe("1");
  clear(s, "hold");
  await first.usage("main");
  await first.host.until("usage");
  expect(reconnectExchanges(s)).toBe("11");
  expect(s.read()[main].refresh).toBe("fixture-private-rotated");
  expect(s.read()[other].refresh).toBe("fixture-private-other-rotated");
  await first.stop();
  await second.stop();
  unlocked(s);
});

for (const end of ["conflict", "abort", "retire", "shutdown"]) test(`re-login waits on its live renewal lock and handles ${end}`, async () => {
  await using s = new Sandbox();
  s.plugin("reconnect", reconnectPlugin);
  const owner = await reconnectHost(s);
  const slot = await owner.login("main");
  const writer = await reconnectHost(s);
  flag(s, "hold");
  owner.list();
  await owner.host.until("load");
  const before = readFileSync(s.file);
  const call = writer.commit(await writer.prepare("main"));
  await writer.ping();
  expect(writer.host.seen.some(frame => frame.type === "saved" || frame.type === "error")).toBe(false);
  expect(existsSync(s.file + ".lock")).toBe(false);
  expect(readFileSync(s.file)).toEqual(before);

  if (end === "abort") { writer.abort(call); await writer.ping(); }
  if (end === "retire") { writer.retire(); expect((await writer.host.until("error")).code).toBe("invalid_state"); }
  if (end === "shutdown") await writer.stop();
  flag(s, "release");
  await owner.host.until("providers");
  if (end === "conflict") {
    // A wrongly accepted commit must fail immediately instead of waiting
    // for an error that will never arrive after the saved frame.
    await expect(writer.host.until("saved")).rejects.toThrow("Unexpected host error: account_changed");
    expect(writer.host.seen.at(-1)).toMatchObject({ type: "error", id: call, code: "account_changed" });
  }
  expect(s.read()[slot].refresh).toBe("fixture-private-rotated");
  expect(writer.host.seen.some(frame => frame.type === "saved")).toBe(false);
  expect(reconnectExchanges(s)).toBe("1");
  await owner.stop();
  if (end !== "shutdown") await writer.stop();
  unlocked(s);
});

test("a re-login waits for a duplicate it would remove and rechecks it after renewal", async () => {
  await using s = new Sandbox();
  s.plugin("reconnect", reconnectPlugin);
  const first = await reconnectHost(s);
  const main = await first.login("main");
  const duplicate = "local#duplicate";
  const rows = s.read();
  s.save({ ...rows, [duplicate]: { ...rows[main], __moepieSeat: "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeef" } });
  const writer = await reconnectHost(s);
  flag(s, "hold");
  await first.usage(duplicate);
  await first.host.until("load");
  const call = writer.commit(await writer.prepare("main"));
  await writer.ping();
  expect(writer.host.seen.some(frame => frame.type === "saved")).toBe(false);
  expect(s.read()[duplicate].refresh).toBe("fixture-private-seed");
  flag(s, "release");
  await first.host.until("usage");
  await expect(writer.host.until("saved")).rejects.toThrow("Unexpected host error: account_changed");
  expect(writer.host.seen.at(-1)).toMatchObject({ type: "error", id: call, code: "account_changed" });
  expect(s.read()[duplicate].refresh).toBe("fixture-private-rotated");
  expect(s.read()[main]).toEqual(rows[main]);
  await first.stop();
  await writer.stop();
  unlocked(s);
});

function unlocked(s: Sandbox) {
  expect(readdirSync(s.dir).filter(n => n.endsWith(".lock") || n.endsWith(".tmp"))).toEqual([]);
}

test("two Bun generations share one exchange even after cancelling and shutting down the owner", async () => {
  await using s = new Sandbox();
  s.plugin("renew", plugin);
  s.save(initial);
  const [first, peer] = await Promise.all([s.host(), s.host()]);
  first.send(list);
  expect((await first.until("load")).loads.inside).toBe(1);
  expect(existsSync(s.file + ".lock")).toBe(false);
  expect(readdirSync(s.dir).filter(n => n.includes(".renew-"))).toHaveLength(1);
  peer.send(list);
  await peer.until("renewing");
  first.send({ v: "1", method: "abort", id: 2 });
  first.send({ v: "1", method: "ping", id: 3 });
  await first.until("pong");
  first.send({ ...stop, id: 4 });
  const changed = { ...initial, foreign: { ...other, custom: { old: false } } };
  s.save(changed);
  writeFileSync(resolve(s.dir, "release"), "1");
  const event = await first.until("auth");
  expect(event.account).toBe(slot);
  expect(s.read()).toEqual({ ...changed, [slot]: rotated });
  expect(s.read(".bak")).toEqual(changed);
  const renewed = await first.until("signIn");
  expect(renewed.said).toBe("renewed");
  expect(renewed.binding).toBe(event.binding);
  await first.stopped();
  expect(first.seen.some(f => f.type === "providers")).toBe(false);
  expect(first.seen.flatMap(f => f.type === "renewing" ? [f.count] : [])).toEqual([1, 0]);
  const answer = await peer.until("providers");
  expect(answer.providers[0]?.models.map(m => m.id)).toEqual(["updated"]);
  expect(peer.seen.some(f => f.type === "signIn" || f.type === "auth")).toBe(false);
  peer.send(stop);
  await peer.stopped();
  expect(readFileSync(resolve(s.dir, "exchanges"), "utf8")).toBe("1");
  unlocked(s);
}, 12000);

test("the real 15 second wait ends before rotation, which still saves during shutdown", async () => {
  await using s = new Sandbox();
  s.plugin("renew", plugin);
  s.save(initial);
  writeFileSync(resolve(s.dir, "slow"), "1");
  const host = await s.host(25000);
  // On macOS performance.now() excludes sleep, but the renewal timer can
  // expire while the machine sleeps. Measure elapsed time across wake there.
  const now = process.platform === "darwin" ? Date.now : () => performance.now();
  const start = now();
  host.send(list);
  expect((await host.until("load")).loads.inside).toBe(1);
  const answer = await host.until("providers");
  expect(now() - start).toBeGreaterThanOrEqual(14950);
  expect(host.seen.flatMap(f => f.type === "renewing" ? [f.count] : [])).toEqual([1]);
  expect(answer.providers[0]?.models.map(m => m.id)).toEqual(["original"]);
  expect(s.read()).toEqual(initial);
  host.send(stop);
  writeFileSync(resolve(s.dir, "release"), "1");
  await host.stopped();
  expect(host.seen.flatMap(f => f.type === "renewing" ? [f.count] : [])).toEqual([1, 0]);
  expect(s.read()).toEqual({ ...initial, [slot]: rotated });
  expect(s.read(".bak")).toEqual(initial);
  unlocked(s);
}, 27000);

for (const refuse of [true, false]) test(`a late ${refuse ? "refusal" : "rotation"} cannot affect a replacement in the same slot`, async () => {
  await using s = new Sandbox();
  s.plugin("renew", plugin);
  s.save(initial);
  const host = await s.host();
  host.send(list);
  await host.until("load");
  if (refuse) writeFileSync(resolve(s.dir, "refuse"), "1");
  const replacement = { ...initial, [slot]: { ...original, uid: "different" } };
  s.save(replacement);
  writeFileSync(resolve(s.dir, "release"), "1");
  await host.until("providers");
  host.send(stop);
  await host.stopped();
  expect(host.seen.some(f => f.type === "auth" || f.type === "signIn")).toBe(false);
  expect(s.read()).toEqual(replacement);
  expect(existsSync(s.file + ".bak")).toBe(false);
  unlocked(s);
}, 12000);

test("a rotation from a good backup saves once, archives corrupt bytes and keeps unknown fields", async () => {
  await using s = new Sandbox();
  s.plugin("renew", plugin);
  const damage = Buffer.from([0, 0xff, 0]);
  const backup = JSON.stringify(initial) + "\r\n";
  writeFileSync(s.file, damage);
  writeFileSync(s.file + ".bak", backup);
  writeFileSync(resolve(s.dir, "release"), "1");
  const host = await s.host();
  host.send(list);
  await host.until("providers");
  host.send(stop);
  await host.stopped();
  expect(s.read()).toEqual({ ...initial, [slot]: rotated });
  expect(readFileSync(s.file + ".bak", "utf8")).toBe(backup);
  const bad = readdirSync(s.dir).filter(n => n.includes(".bad-"));
  expect(bad).toHaveLength(1);
  expect(readFileSync(resolve(s.dir, bad[0]!))).toEqual(damage);
  unlocked(s);
}, 12000);
