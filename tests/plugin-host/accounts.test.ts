import { expect, test } from "bun:test";
import type { Fetch, Provider } from "../../plugin-host/src/wire.ts";
import { Sandbox } from "./hosts.ts";

const plugin = (id: string) => `export default ({magpie,client}) => {
  const id = '${id}';
  const check = async auth => {
    const key = magpie.account(id);
    if (auth.key !== 'fixture-private-' + key) throw new Error('fixture-private');
    auth.nested.value = 9;
    await Bun.sleep(key.includes('#') ? 5 : 20);
    if (magpie.account(id) !== key) throw new Error('fixture-private');
    return key;
  };
  return {
    provider: {id, async models(_, {auth}) {
      const key = await check(auth);
      return {common:{name:key}, [key]:{api:{id:'native-' + key}}};
    }},
    auth: {provider:id, methods:[{type:'api'}], loader:async get => {
      const key = await check(await get());
      return {baseURL:'https://local.invalid', fetch:async url => {
        if (await check(await get()) !== key) throw new Error('fixture-private');
        if (url.endsWith('/write')) await client.auth.set({path:{id},body:{...await get(), written:key}});
        if (url.endsWith('/wrong')) await client.auth.remove({path:{id:'foreign'}});
        if (url.endsWith('/remove')) await client.auth.remove({path:{id}});
        return new Response(key);
      }};
    }},
  };
}`;
const keys = ["p", "p#2", "q", "q#2"];
const initial = Object.fromEntries(keys.map(key => [key, { type: "api", accountId: "same", key: "fixture-private-" + key, nested: {value:1} }]));
function fetch(id: number, p: Provider, index: number, path: string, overrides?: Partial<Fetch>) {
  const row = p.accounts[index]!;
  return { v: "1", method: "fetch", id, window: 524288, params: { account: row.key, binding: row.binding, provider: p.id,
    path, method: "POST", model: row.key, session: "", proxy: "direct", headers: {}, ...overrides } } as const;
}

test("concurrent loaders, timers and writes stay with one of four exact slots across two providers", async () => {
  await using s = new Sandbox();
  s.plugin("p", plugin("p"));
  s.plugin("q", plugin("q"));
  s.save(initial);
  const h = await s.host();
  h.send({ v: "1", method: "providers", id: 2 });
  const { providers } = await h.until("providers");
  const [p, q] = providers;
  expect(providers.flatMap(p => p.accounts.map(a => a.key))).toEqual(keys);
  expect(providers.flatMap(p => p.accounts.map(a => a.models))).toEqual(keys.map(k => ["common", k]));
  expect(providers.map(p => p.models[0]?.name)).toEqual(["p", "q"]);
  expect(new Set(providers.flatMap(p => p.accounts.map(a => a.binding))).size).toBe(4);
  let id = 3;
  for (const entry of providers) for (const i of [0, 1]) h.send(fetch(id++, entry, i, i ? "/write" : "/read"));
  for (let i = 0; i < 4; i++) await h.until("end");
  const data = h.seen.flatMap(f => f.type === "chunk" ? [{ id: f.id, value: Buffer.from(f.data, "base64").toString() }] : []);
  expect(data.sort((a,b) => a.id - b.id).map(x => x.value)).toEqual(keys);
  expect(h.seen.flatMap(f => f.type === "auth" ? [f.account] : []).sort()).toEqual(["p#2", "q#2"]);
  const saved = s.read();
  for (const k of keys) expect(saved[k]).toEqual(k.includes("#") ? { ...initial[k], written: k } : initial[k]);
  for (const msg of [fetch(id++, p!, 1, "/read"), fetch(id++, p!, 0, "/read", { account: "q" }),
    fetch(id++, p!, 0, "/read", { binding: q!.accounts[0]!.binding }), fetch(id++, p!, 0, "/wrong"),
    fetch(id++, p!, 0, "/read", { account: "", binding: "" })]) {
    h.send(msg);
    expect(await h.until("error")).toMatchObject({ id: msg.id, code: "account_changed", reason: null });
  }
  expect(s.read()).toEqual(saved);
  s.save({ ...saved, p: { ...saved.p, accountId: "new login" } });
  h.send(fetch(id++, p!, 0, "/read"));
  expect((await h.until("error")).code).toBe("account_changed");
  h.send(fetch(id++, q!, 0, "/remove"));
  await h.until("end");
  expect(s.read().q).toBeUndefined();
  expect(s.read()["q#2"]).toEqual(saved["q#2"]);
  h.send({ v: "1", method: "shutdown", id });
  await h.stopped();
}, 12000);
