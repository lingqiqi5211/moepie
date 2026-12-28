import { expect, test } from "bun:test";
import { statSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { Sandbox } from "./hosts.ts";

const list = { v: "1", method: "providers", id: 2 } as const;
const stop = { v: "1", method: "shutdown", id: 3 } as const;

const plugin = `export default () => ({
  auth: { provider: 'local' },
  provider: { id: 'local', models(_, {auth}) {
    switch (auth?.accountId) {
      case 'expired':
      case 'renewed':
      case 'kept':
        throw Object.assign(new Error('fixture-private-model-error'), {signIn: auth.accountId});
      case 'unknown':
        throw new Error('fixture-private-model-error');
      default:
        return {available: {}};
    }
  }},
})`;

test("model hooks report only explicit sign-in evidence for the selected seat", async () => {
  await using s = new Sandbox();
  s.plugin("lapse", plugin);
  const stored = Object.fromEntries(["expired", "renewed", "kept", "unknown", "healthy"].map(name =>
    [`local#${name}`, { type: "api", accountId: name, key: `fixture-private-${name}` }]));
  s.save(stored);
  const host = await s.host();
  host.send({ ...list, inventory: true });
  const inventory = await host.until("providers");
  expect(host.seen.some(frame => frame.type === "signIn")).toBe(false);
  host.send({ ...list, id: 3 });
  const answer = await host.until("providers");
  host.send({ ...stop, id: 4 });
  await host.stopped();
  expect(answer.providers[0]?.models.map(model => model.id)).toEqual(["available"]);
  expect(s.read()).toEqual(stored);

  const bindings = new Map(inventory.providers[0]?.accounts.map(seat => [seat.key, seat.binding]));
  const events = host.seen.flatMap(frame => frame.type === "signIn" ? [frame] : []);
  expect(events.map(frame => [frame.account, frame.said]).sort()).toEqual([
    ["local#expired", "expired"], ["local#kept", "kept"], ["local#renewed", "renewed"],
  ]);
  for (const frame of events) {
    expect(frame.provider).toBe("local");
    expect(bindings.get(frame.account)).toBe(frame.binding);
  }
});

test("a delayed model refusal cannot follow a replaced slot into another host", async () => {
  await using s = new Sandbox();
  s.plugin("lapse", `import { existsSync } from 'node:fs';
    export default ({magpie}) => ({ auth: { provider: 'local' },
      provider: { id: 'local', async models(_, {auth}) {
        if (auth.accountId === 'replacement') return {fresh: {}};
        magpie.load('local', {started: 1});
        for (let i = 0; i < 500 && !existsSync('release'); i++) await Bun.sleep(10);
        if (!existsSync('release')) throw new Error('fixture-private-not-released');
        throw Object.assign(new Error('fixture-private-old-refusal'), {signIn: 'expired'});
      }},
    });`);
  const original = { type: "api", accountId: "original", key: "fixture-private-old",
    __moepieSeat: "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee" };
  s.save({ local: original });
  const first = await s.host();
  first.send({ ...list, inventory: true });
  const before = (await first.until("providers")).providers[0]!.accounts[0]!;
  first.send({ ...list, id: 3 });
  expect((await first.until("load")).loads.started).toBe(1);
  s.save({ local: { ...original, accountId: "replacement", key: "fixture-private-new",
    __moepieSeat: "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeef" } });
  const second = await s.host();
  second.send(list);
  const current = (await second.until("providers")).providers[0]!.accounts[0]!;
  expect(current.seat).not.toBe(before.seat);
  expect(current.binding).not.toBe(before.binding);
  writeFileSync(resolve(s.dir, "release"), "1");
  const late = await first.until("providers");
  expect(late.providers[0]?.accounts[0]?.fellBack).toBe(true);
  first.send({ ...stop, id: 4 });
  second.send(stop);
  await first.stopped();
  await second.stopped();
  expect(first.seen.some(frame => frame.type === "signIn")).toBe(false);
  expect(second.seen.some(frame => frame.type === "signIn")).toBe(false);
});

test("a pending reply keeps evidence through a re-login of only the other slot", async () => {
  for (const reconnected of ["local#other", "local"] as const) {
    await using s = new Sandbox();
    s.plugin("lapse", `import { existsSync } from 'node:fs';
      export default ({magpie}) => ({ auth: { provider: 'local', methods: [{type:'api'}],
        same: (a, b) => a.key === b.key,
        loader: async () => ({baseURL:'https://local.invalid', async fetch() {
          magpie.load('local', {waiting: 1});
          for (let i = 0; i < 500 && !existsSync('reply-release'); i++) await Bun.sleep(10);
          if (!existsSync('reply-release')) throw new Error('fixture-private-not-released');
          return new Response(null, {status:403, headers:{'x-magpie-sign-in':'expired'}});
        }}) }, provider: {id:'local', models: () => ({m: {}})} });`);
    const rows = {
      "local": { type: "api", accountId: "left", key: "fixture-private-left" },
      "local#other": { type: "api", accountId: "right", key: "fixture-private-right" },
    };
    s.save(rows);
    const host = await s.host();
    host.send(list);
    const accounts = (await host.until("providers")).providers[0]!.accounts;
    const binding = accounts.find(a => a.key === "local")!.binding;
    const target = accounts.find(a => a.key === reconnected)!;
    host.send({ v: "1", id: 3, method: "fetch", window: 524288, params: {
      account: "local", provider: "local", binding, proxy: "direct", method: "POST", model: "m",
      path: "/chat/completions", headers: {}, session: "fixture",
    } });
    expect((await host.until("load")).loads.waiting).toBe(1);
    const before = statSync(s.file, { bigint: true });
    host.send({ v: "1", id: 4, method: "apiKey", params: {
      provider: "local", account: target.key, binding: target.binding, index: 0, inputs: {}, proxy: "direct",
    }, key: rows[reconnected].key });
    host.send({ v: "1", id: 5, method: "commitLogin", handle: (await host.until("prepared")).handle });
    expect((await host.until("saved")).account).toBe(reconnected);
    const after = statSync(s.file, { bigint: true });
    expect(after.mtimeNs).toBeGreaterThan(before.mtimeNs);
    expect(s.read()).toEqual(rows);
    writeFileSync(resolve(s.dir, "reply-release"), "1");
    const reply = await host.until("head");
    expect(reply.signIn).toBe("expired");
    if (reconnected === "local") expect(reply.proof).toBeUndefined();
    else {
      expect(reply.proof?.binding).toBe(binding);
      expect(reply.proof?.version.modified).toBe(String(after.mtimeNs));
    }
    host.send({ ...stop, id: 6 });
    await host.stopped();
  }
});

test("a late usage reading keeps the order of its original binding observation", async () => {
  await using s = new Sandbox();
  s.plugin("lapse", `import { existsSync } from 'node:fs';
    export default ({magpie}) => ({ auth: { provider: 'local', async usage(get) {
      await get();
      magpie.load('local', {reading: 1});
      for (let i = 0; i < 500 && !existsSync('usage-release'); i++) await Bun.sleep(10);
      if (!existsSync('usage-release')) throw new Error('fixture-reading-not-released');
      return {signIn:'renewed'};
    }, loader: async () => ({baseURL:'https://local.invalid', fetch: async () => new Response(null, {
      status: 403, headers: {'x-magpie-sign-in':'expired'}
    })}) }, provider: {id: 'local', models: () => ({m: {}})} });`);
  s.save({ local: { type: "api", key: "fixture-private-usage" } });
  const host = await s.host();
  host.send(list);
  const { binding } = (await host.until("providers")).providers[0]!.accounts[0]!;
  const params = { account: "local", provider: "local", binding, proxy: "direct" };
  host.send({ v: "1", id: 3, method: "usage", params });
  expect((await host.until("load")).loads.reading).toBe(1);
  host.send({ v: "1", id: 4, method: "fetch", window: 524288, params: { ...params,
    method: "POST", model: "m", path: "/chat/completions", headers: {}, session: "fixture" } });
  const rejected = await host.until("head");
  expect(rejected.signIn).toBe("expired");
  expect(rejected.proof?.binding).toBe(binding);
  writeFileSync(resolve(s.dir, "usage-release"), "1");
  const reading = await host.until("signIn");
  expect(reading.said).toBe("renewed");
  expect(reading.proof?.binding).toBe(binding);
  expect(reading.proof?.version).toEqual(rejected.proof?.version);
  expect(reading.proof!.order).toBeLessThan(rejected.proof!.order);
  expect((await host.until("usage")).reading.signIn).toBe("renewed");
  host.send({ ...stop, id: 5 });
  await host.stopped();
  expect(JSON.stringify(host.seen)).not.toContain("fixture-private-usage");
});
