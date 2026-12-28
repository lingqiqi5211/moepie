import { expect, test } from "bun:test";
import { once } from "node:events";
import { createServer } from "node:http";
import { routedFetch, through } from "../../plugin-host/src/route.ts";
import { Sandbox } from "./hosts.ts";

// Only the fake proxy can get a socket, and it never connects to the address
// in the request. An unintended direct route only produces a fixture marker.
test("empty routes inherit the global proxy, explicit direct bypasses it", async () => {
  const seen: [string, string | undefined][] = [];
  const proxy = createServer((request, response) => {
    seen.push([request.url!, request.headers["proxy-authorization"]]);
    response.setHeader("connection", "close");
    response.end("proxied");
  });
  proxy.listen(0, "127.0.0.1");
  await once(proxy, "listening");
  const address = proxy.address();
  if (!address || typeof address === "string") throw new Error("Missing fixture address");
  const url = `http://relay:fixture-private@127.0.0.1:${address.port}`;
  const origin = "http://192.0.2.10";
  const send = routedFetch(Object.assign((input: Parameters<typeof fetch>[0], init?: RequestInit & { proxy?: string }) => {
    if (init?.proxy === url) return fetch(input, { ...init, signal: AbortSignal.timeout(2500) });
    return Promise.resolve(new Response("direct"));
  }, fetch));
  const policy = { http: url, https: "", bypass: [] };
  try {
    expect(await through("", () => send(`${origin}/inherited`).then(r => r.text()), policy)).toBe("proxied");
    expect(await through("direct", () => send(`${origin}/explicit`).then(r => r.text()), policy)).toBe("direct");
    expect(seen).toEqual([[`${origin}/inherited`, `Basic ${btoa("relay:fixture-private")}`]]);
  } finally {
    proxy.closeAllConnections();
    await new Promise<void>(resolve => proxy.close(() => resolve()));
  }
});

test("inherited routes apply protocol, environment and system exceptions, and LAN bypass", async () => {
  const send = routedFetch(Object.assign((_input: Parameters<typeof fetch>[0], init?: RequestInit & { proxy?: string }) =>
    Promise.resolve(new Response(init?.proxy || "direct")), fetch));
  const env = { http: "http://relay.invalid:81", https: "https://relay.invalid:82", bypass: ["192.0.2.11"] };
  const sys = { ...env, bypass: ["<local>", "*.bypassed.invalid"], system: true };
  for (const [target, choice, policy, expected] of [
    ["http://192.0.2.10", "", env, env.http],
    ["https://192.0.2.10", "", env, env.https],
    ["http://192.0.2.11", "", env, "direct"],
    ["http://shortname", "", sys, "direct"],
    ["https://edge.bypassed.invalid", "", sys, "direct"],
    ["https://[2001:db8::1]", "", sys, env.https],
    ["http://100.64.0.1", "", env, "direct"],
    ["https://[::ffff:10.0.0.2]", "", env, "direct"],
    ["https://host.local", "", env, "direct"],
    ["https://host.local", "relay.invalid:81", env, env.http],
    ["http://[::ffff:127.0.0.1]", env.http, env, "direct"],
  ] as const) {
    expect(await through(choice, () => send(target).then(r => r.text()), policy)).toBe(expected);
  }
  await expect(through("socks5://127.0.0.1:1", () => send("https://192.0.2.10"), env)).rejects.toThrow("proxy");
});

test("SOCKS relays keep literal LAN, loopback, bypass and explicit account decisions", async () => {
  const seen: string[] = [];
  const send = routedFetch(Object.assign((_input: Parameters<typeof fetch>[0], init?: RequestInit & { proxy?: string }) => {
    seen.push(init?.proxy || "direct");
    return Promise.resolve(new Response());
  }, fetch));
  const http = "http://127.0.0.1:4401", https = "http://127.0.0.1:4402";
  const policy = { http, https, httpSocks: true, httpsSocks: true, bypass: ["except.invalid"] };
  for (const [choice, target] of [
    ["", "http://vendor.invalid"], ["", "https://vendor.invalid"], ["", "https://except.invalid"],
    ["", "http://192.168.10.1"], ["", "http://printer.local"], [https, "http://printer.local"],
    [https, "http://127.0.0.1"], ["direct", "https://vendor.invalid"],
  ] as const) await through(choice, () => send(target), policy);
  await expect(through("", () => send("https://vendor.invalid"), { ...policy, https: "invalid://" })).rejects.toThrow("proxy");
  expect(seen).toEqual([http, https, "direct", "direct", "direct", https, "direct", "direct"]);
});

test("NO_PROXY supports CIDR, bracketed IPv6 and exact ports", async () => {
  const send = routedFetch(Object.assign((_input: Parameters<typeof fetch>[0], init?: RequestInit & { proxy?: string }) =>
    Promise.resolve(new Response(init?.proxy || "direct")), fetch));
  const https = "http://relay.invalid:82";
  const env = { http: https, https, bypass: [
    "192.0.2.0/24", "[2001:0db8::1]", "[2001:db8::2]:8443", "198.51.100.10:443", "2001:db8:1::/48",
    "198.51.100.0/99", "198.51.100.0/", "198.51.100.0/24/1", "2001:db8::/129", "2001:db8::443",
  ] };
  for (const [url, expected] of [
    ["http://192.0.2.10", "direct"], ["http://192.0.3.10", https],
    ["https://[2001:db8::1]", "direct"], ["https://[2001:db8::2]:8443", "direct"],
    ["https://[2001:db8::2]", https], ["https://198.51.100.10", "direct"],
    ["https://198.51.100.10:8443", https], ["https://[2001:db8:1::2]", "direct"],
    ["https://[2001:db8::443]:8080", "direct"], ["https://[2001:db8:2::2]", https],
    ["http://198.51.100.10", https], ["https://198.51.100.11", https],
  ] as const) expect(await through("", () => send(url).then(r => r.text()), env)).toBe(expected);
  expect(await through(https, () => send("http://192.0.2.10").then(r => r.text()), env)).toBe(https);

  // A selected SOCKS route is refused before DNS. This also keeps the domain
  // mismatch case offline while checking the decision at the actual URL.
  const domain = { ...env, https: "socks5://127.0.0.1:1", bypass: ["api.invalid:8443"] };
  expect(await through("", () => send("https://api.invalid:8443").then(r => r.text()), domain)).toBe("direct");
  await expect(through("", () => send("https://api.invalid"), domain)).rejects.toThrow("proxy");
});

test("cold inventory binds both seats without calling either models hook", async () => {
  await using box = new Sandbox();
  box.plugin("local", `export default () => ({
    auth: { provider: "local", methods: [{ type: "api" }] },
    provider: { id: "local", models() { return { "models-hook-ran": {} }; } },
  });`);
  box.save({ local: { type: "api", key: "fixture-private" }, "local#other": { type: "api", key: "second-fixture-private" } });
  const host = await box.host();
  const request = { v: "1", id: 2, method: "providers", inventory: true } as const;
  host.send(request);
  const provider = (await host.until("providers")).providers[0]!;
  expect(provider.models).toEqual([]);
  expect(provider.accounts.map(a => a.key)).toEqual(["local", "local#other"]);
  expect(provider.accounts.every(a => a.binding.length > 0)).toBe(true);
  const bindings = { local: Object.fromEntries(provider.accounts.map(a => [a.key, a.binding])) };
  box.save({ local: { type: "api", key: "replacement-fixture-private" }, "local#other": { type: "api", key: "second-fixture-private" } });
  host.send({ v: "1", id: 3, method: "providers", bindings });
  expect((await host.until("error")).code).toBe("account_changed");
  host.send({ ...request, id: 4 });
  const current = (await host.until("providers")).providers[0]!;
  expect(current.accounts[0]!.binding).not.toBe(provider.accounts[0]!.binding);
  expect(current.accounts[1]!.binding).toBe(provider.accounts[1]!.binding);
  host.send({ v: "1", id: 5, method: "providers", proxies: { local: { local: "invalid://" } },
    bindings: { local: Object.fromEntries(current.accounts.map(a => [a.key, a.binding])) } });
  const listed = (await host.until("providers")).providers[0]!;
  expect(listed.models.map(m => m.id)).toEqual(["models-hook-ran"]);
  expect(listed.accounts.map(a => a.fellBack)).toEqual([true, false]);
  host.send({ v: "1", id: 6, method: "shutdown" });
  await host.stopped();
});

test("the listing, renewal, fetch, and login use the selected policy on a live host", async () => {
  await using box = new Sandbox();
  const routed = new URL("../../plugin-host/src/route.ts", import.meta.url).href;
  box.plugin("local", `
    import { routedFetch } from ${JSON.stringify(routed)};
    globalThis.fetch = routedFetch((_url, init) => Promise.resolve(new Response(init?.proxy || 'direct')));
    const route = () => fetch('https://192.0.2.10/route').then(r => r.text());
    const model = async () => new URL(await route()).hostname.split('.')[0];
    export default () => ({
      provider: { id:'local', async models() { return { [await model()]: {} }; } },
      auth: { provider: 'local', methods: [{type:'oauth',async authorize() {
        if (await model() !== 'global') throw Error('bad authorize route');
        return { method:'auto', async callback() {
          if (await model() !== 'global') throw Error('bad callback route');
          return { type:'success', accountId:'third', refresh:'third-fixture-private' };
        }};
      }}], async refresh() {
        const via = await model();
        return { type:'success', refresh:'fixture-private', access:'via-' + via, expires:Date.now()+9999999 };
      }, async loader() {
        return { baseURL:'https://192.0.2.10', async fetch() { return new Response(null, {headers:{'X-Via':await model()}}); } };
      } },
    });
  `);
  const oauth = { type: "oauth", access: "old-fixture-private", refresh: "fixture-private", expires: 1 };
  box.save({ local: { ...oauth, accountId: "alpha" }, "local#b": { ...oauth, accountId: "beta" } });
  const host = await box.host();
  const global = { http: "", https: "http://global.invalid", bypass: [] };
  const proxies = { local: { "": "http://provider.invalid", local: "http://account.invalid", "local#b": "" } };
  const list = async (id: number, policy = global) => {
    host.send({ v: "1", id, method: "providers", inventory: true });
    const inventory = (await host.until("providers")).providers[0]!;
    const bindings = { local: Object.fromEntries(inventory.accounts.map(a => [a.key, a.binding])) };
    host.send({ v: "1", id: id + 1, method: "providers", proxies, bindings, global: policy });
    return (await host.until("providers")).providers[0]!;
  };
  const first = await list(2);
  expect(first.accounts.map(a => a.models)).toEqual([["account"], ["global"]]);
  expect(box.read().local.access).toBe("via-account");
  expect(box.read()["local#b"].access).toBe("via-global");
  let id = 4;
  for (const row of first.accounts) {
    host.send({ v: "1", id: id++, method: "fetch", window: 524288, params: {
      provider: first.id, account: row.key, binding: row.binding, proxy: row.key === "local" ? proxies.local.local : "",
      global, model: row.models![0]!, path: "/chat", method: "POST", headers: {}, session: "",
    } });
    expect((await host.until("head")).headers["x-via"]).toBe(row.models![0]!);
    await host.until("end");
  }
  host.send({ v: "1", id: id++, method: "authorize", params: { provider: first.id, account: "", binding: "", proxy: "", global, index: 0, inputs: {} } });
  const { handle } = await host.until("challenge");
  host.send({ v: "1", id: id++, method: "callback", handle, reply: "auto" });
  expect((await host.until("prepared")).account.startsWith("local#")).toBe(true);
  const current = await list(id, { ...global, https: "http://changed.invalid" });
  expect(current.accounts.map(a => a.models)).toEqual([["account"], ["changed"]]);
  expect(current.accounts.map(a => a.binding)).toEqual(first.accounts.map(a => a.binding));
  host.send({ v: "1", id: id + 2, method: "shutdown" });
  await host.stopped();
});
