import { expect, test } from "bun:test";
import { existsSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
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
  expect((await first.until("signIn")).said).toBe("renewed");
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
  const start = performance.now();
  host.send(list);
  const answer = await host.until("providers");
  expect(performance.now() - start).toBeGreaterThanOrEqual(14950);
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
