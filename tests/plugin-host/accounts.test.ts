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

test("same-byte re-login and sign-out invalidate in-flight get and set on that seat only", async () => {
  await using s = new Sandbox();
  const oauthInitial = {
    p: { type: "oauth", refresh: "fixture-private-refresh", access: "fixture-private-old", accountId: "seat-x" },
    "p#2": { type: "oauth", refresh: "fixture-private-other", access: "fixture-private-peer", accountId: "seat-y" },
  };
  s.save(oauthInitial);
  s.plugin("p", `import { existsSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
export default ({ client }) => {
  const dir = process.cwd();
  const mark = name => writeFileSync(resolve(dir, name), "", { flag: "wx" });
  async function wait(name) {
    const end = performance.now() + 8000;
    while (!existsSync(resolve(dir, name))) {
      if (performance.now() >= end) throw new Error("missing " + name);
      await Bun.sleep(5);
    }
  }
  return {
    provider: { id: "p", models() { return { demo: {} }; } },
    auth: {
      provider: "p",
      methods: [{
        type: "oauth",
        authorize() {
          return {
            method: "auto",
            callback: () => ({
              type: "success",
              accountId: "seat-x",
              access: "fixture-private-old",
              refresh: "fixture-private-refresh",
            }),
          };
        },
      }],
      loader: get => ({
        baseURL: "https://local.invalid",
        async fetch(url) {
          const old = await get();
          if (url.endsWith("/hold-get")) {
            mark("get-ready");
            await wait("go-1");
            await get();
            return new Response("ok");
          }
          if (url.endsWith("/hold-set")) {
            mark("set-ready");
            await wait("go-1");
            await client.auth.set({ path: { id: "p" }, body: { ...old, access: "fixture-private-next", refresh: "fixture-private-rot" } });
            return new Response("ok");
          }
          if (url.endsWith("/peer-set")) {
            mark("peer-ready");
            await wait("go-1");
            await client.auth.set({ path: { id: "p" }, body: { ...old, access: "fixture-private-peer-next", refresh: "fixture-private-peer-rot" } });
            return new Response("ok");
          }
          if (url.endsWith("/hold-signout")) {
            mark("signout-ready");
            await wait("go-2");
            await client.auth.set({ path: { id: "p" }, body: { ...old, access: "fixture-private-after-out", refresh: "fixture-private-rot-2" } });
            return new Response("ok");
          }
          if (url.endsWith("/hold-new-login")) {
            mark("new-login-ready");
            await wait("go-3");
            await client.auth.set({ path: { id: "p" }, body: { ...old, access: "fixture-private-after-new", refresh: "fixture-private-rot-3" } });
            return new Response("ok");
          }
          return new Response("ok");
        },
      }),
    },
  };
};`);
  const { existsSync, writeFileSync } = await import("node:fs");
  const { resolve } = await import("node:path");
  const waitMark = async (name: string) => {
    const end = performance.now() + 8000;
    while (!existsSync(resolve(s.dir, name))) {
      if (performance.now() >= end) throw new Error("missing " + name);
      await Bun.sleep(5);
    }
  };
  const h = await s.host(12000);
  h.send({ v: "1", method: "providers", id: 2 });
  const p = (await h.until("providers")).providers[0]!;
  let id = 3;
  const callGet = fetch(id++, p, 0, "/hold-get", { model: "demo" });
  const callSet = fetch(id++, p, 0, "/hold-set", { model: "demo" });
  const callPeer = fetch(id++, p, 1, "/peer-set", { model: "demo" });
  h.send(callGet);
  h.send(callSet);
  h.send(callPeer);
  await Promise.all([waitMark("get-ready"), waitMark("set-ready"), waitMark("peer-ready")]);
  // Same-byte re-login on p (reconnect=true)
  h.send({ v: "1", method: "authorize", id: id++, params: {
    provider: "p", account: "p", binding: p.accounts[0]!.binding, proxy: "direct", index: 0, inputs: {},
  } });
  const ch1 = await h.until("challenge");
  h.send({ v: "1", method: "callback", id: id++, handle: ch1.handle, reply: "auto" });
  const prep1 = await h.until("prepared");
  const beforeRow = JSON.stringify(s.read().p);
  h.send({ v: "1", method: "commitLogin", id: id++, handle: prep1.handle });
  expect((await h.until("saved")).account).toBe("p");
  expect(JSON.stringify(s.read().p)).toBe(beforeRow);
  writeFileSync(resolve(s.dir, "go-1"), "");
  const results1 = new Map<number, string>();
  while (results1.size < 3) {
    const f = await h.until("end", "error");
    if (f.id === callGet.id || f.id === callSet.id || f.id === callPeer.id) {
      results1.set(f.id, f.type === "error" ? f.code : "end");
    }
  }
  expect(results1.get(callGet.id)).toBe("account_changed");
  expect(results1.get(callSet.id)).toBe("account_changed");
  expect(results1.get(callPeer.id)).toBe("end");
  expect(s.read().p).toEqual(oauthInitial.p);
  expect(s.read()["p#2"].access).toBe("fixture-private-peer-next");
  // Subcase 2: signOut bumps signIn so even restoring identical bytes rejects pre-signOut set
  h.send({ v: "1", method: "providers", id: id++ });
  const p2 = (await h.until("providers")).providers[0]!;
  const callOut = fetch(id++, p2, 0, "/hold-signout", { model: "demo" });
  h.send(callOut);
  await waitMark("signout-ready");
  h.send({ v: "1", method: "signOut", id: id++, params: {
    provider: "p", account: "p", binding: p2.accounts[0]!.binding, proxy: "direct",
  } });
  await h.until("ack");
  // Restore exact same bytes after signOut so row revision matches, proving signOut itself bumped signIn.
  s.save({ ...s.read(), p: oauthInitial.p });
  expect(JSON.stringify(s.read().p)).toBe(beforeRow);
  writeFileSync(resolve(s.dir, "go-2"), "");
  const f2 = await h.until("end", "error");
  expect(f2).toMatchObject({ id: callOut.id, type: "error", code: "account_changed" });
  expect(s.read().p).toEqual(oauthInitial.p);
  // Subcase 3 (C-2): real saveLogin with reconnect=false (creating absent seat) bumps signIn
  h.send({ v: "1", method: "providers", id: id++ });
  const p3 = (await h.until("providers")).providers[0]!;
  const callNew = fetch(id++, p3, 0, "/hold-new-login", { model: "demo" });
  h.send(callNew);
  await waitMark("new-login-ready");
  // Remove seat p directly on disk (without signOut) so signIn stays unchanged until saveLogin(reconnect=false) runs.
  const withoutP = { ...s.read() };
  delete withoutP.p;
  s.save(withoutP);
  h.send({ v: "1", method: "authorize", id: id++, params: {
    provider: "p", account: "", binding: "", proxy: "direct", index: 0, inputs: {},
  } });
  const ch3 = await h.until("challenge");
  h.send({ v: "1", method: "callback", id: id++, handle: ch3.handle, reply: "auto" });
  const prep3 = await h.until("prepared");
  h.send({ v: "1", method: "commitLogin", id: id++, handle: prep3.handle });
  expect((await h.until("saved")).account).toBe("p");
  // Restore exact original bytes (without new __moepieSeat) so row revision matches again;
  // only saveLogin(reconnect=false) bumping signIn can reject callNew.
  s.save({ ...s.read(), p: oauthInitial.p });
  expect(JSON.stringify(s.read().p)).toBe(beforeRow);
  writeFileSync(resolve(s.dir, "go-3"), "");
  const f3 = await h.until("end", "error");
  expect(f3).toMatchObject({ id: callNew.id, type: "error", code: "account_changed" });
  expect(s.read().p).toEqual(oauthInitial.p);
  h.send({ v: "1", method: "shutdown", id });
  await h.stopped();
}, 15000);

test("auth_unknown on commitLogin and signOut conservatively bumps signIn and preserves auth_unknown", async () => {
  await using s = new Sandbox();
  const oauthInitial = {
    p: { type: "oauth", refresh: "fixture-private-refresh", access: "fixture-private-old", accountId: "seat-x" },
  };
  s.save(oauthInitial);
  s.plugin("p", `import { existsSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
export default ({ client }) => {
  const dir = process.cwd();
  const mark = name => writeFileSync(resolve(dir, name), "", { flag: "wx" });
  async function wait(name) {
    const end = performance.now() + 8000;
    while (!existsSync(resolve(dir, name))) {
      if (performance.now() >= end) throw new Error("missing " + name);
      await Bun.sleep(5);
    }
  }
  return {
    provider: { id: "p", models() { return { demo: {} }; } },
    auth: {
      provider: "p",
      methods: [{
        type: "oauth",
        authorize() {
          return {
            method: "auto",
            callback: () => ({
              type: "success",
              accountId: "seat-x",
              access: "fixture-private-old",
              refresh: "fixture-private-refresh",
            }),
          };
        },
      }],
      loader: get => ({
        baseURL: "https://local.invalid",
        async fetch(url) {
          const old = await get();
          if (url.endsWith("/hold-get")) {
            mark("u-get-ready");
            await wait("u-go-1");
            await get();
            return new Response("ok");
          }
          if (url.endsWith("/hold-set")) {
            mark("u-set-ready");
            await wait("u-go-1");
            await client.auth.set({ path: { id: "p" }, body: { ...old, access: "fixture-private-next", refresh: "fixture-private-rot" } });
            return new Response("ok");
          }
          if (url.endsWith("/hold-signout")) {
            mark("u-out-ready");
            await wait("u-go-2");
            await client.auth.set({ path: { id: "p" }, body: { ...old, access: "fixture-private-next2", refresh: "fixture-private-rot2" } });
            return new Response("ok");
          }
          return new Response("ok");
        },
      }),
    },
  };
};`);
  const { existsSync, writeFileSync } = await import("node:fs");
  const { resolve } = await import("node:path");
  const waitMark = async (name: string) => {
    const end = performance.now() + 8000;
    while (!existsSync(resolve(s.dir, name))) {
      if (performance.now() >= end) throw new Error("missing " + name);
      await Bun.sleep(5);
    }
  };
  const h = await s.host(12000);
  h.send({ v: "1", method: "providers", id: 2 });
  const p = (await h.until("providers")).providers[0]!;
  let id = 3;
  // Part 1: commitLogin receives auth_unknown
  const callGet = fetch(id++, p, 0, "/hold-get", { model: "demo" });
  const callSet = fetch(id++, p, 0, "/hold-set", { model: "demo" });
  h.send(callGet);
  h.send(callSet);
  await Promise.all([waitMark("u-get-ready"), waitMark("u-set-ready")]);
  h.send({ v: "1", method: "authorize", id: id++, params: {
    provider: "p", account: "p", binding: p.accounts[0]!.binding, proxy: "direct", index: 0, inputs: {},
  } });
  const ch = await h.until("challenge");
  h.send({ v: "1", method: "callback", id: id++, handle: ch.handle, reply: "auto" });
  const prep = await h.until("prepared");
  h.auth.paused = true;
  const commitId = id++;
  h.send({ v: "1", method: "commitLogin", id: commitId, handle: prep.handle });
  const loginSave = await h.auth.until("saveAuth");
  h.auth.finish(loginSave, "unknown");
  h.auth.paused = false;
  expect(await h.until("error")).toMatchObject({ id: commitId, code: "auth_unknown" });
  writeFileSync(resolve(s.dir, "u-go-1"), "");
  const r1 = new Map<number, string>();
  while (r1.size < 2) {
    const f = await h.until("end", "error");
    if (f.id === callGet.id || f.id === callSet.id) r1.set(f.id, f.type === "error" ? f.code : "end");
  }
  expect(r1.get(callGet.id)).toBe("account_changed");
  expect(r1.get(callSet.id)).toBe("account_changed");
  expect(s.read().p).toEqual(oauthInitial.p);
  // Part 2: signOut receives auth_unknown
  const callOut = fetch(id++, p, 0, "/hold-signout", { model: "demo" });
  h.send(callOut);
  await waitMark("u-out-ready");
  h.auth.paused = true;
  const outId = id++;
  const after = h.auth.seen.length;
  h.send({ v: "1", method: "signOut", id: outId, params: {
    provider: "p", account: "p", binding: p.accounts[0]!.binding, proxy: "direct",
  } });
  const outSave = await h.auth.until("saveAuth", after);
  h.auth.finish(outSave, "unknown");
  h.auth.paused = false;
  expect(await h.until("error")).toMatchObject({ id: outId, code: "auth_unknown" });
  writeFileSync(resolve(s.dir, "u-go-2"), "");
  const fOut = await h.until("end", "error");
  expect(fOut).toMatchObject({ id: callOut.id, type: "error", code: "account_changed" });
  expect(s.read().p).toEqual(oauthInitial.p);
  h.send({ v: "1", method: "shutdown", id });
  await h.stopped();
}, 15000);

test("auth_unknown on saveLogin with duplicates invalidates both target and duplicate seats", async () => {
  await using s = new Sandbox();
  const initial = {
    p: { type: "oauth", refresh: "fixture-private-refresh", access: "fixture-private-old", accountId: "seat-x" },
    "p#dup": { type: "oauth", refresh: "fixture-private-dup-ref", access: "fixture-private-dup", accountId: "seat-x" },
  };
  s.save(initial);
  s.plugin("p", `import { existsSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
export default ({ client }) => {
  const dir = process.cwd();
  const mark = name => writeFileSync(resolve(dir, name), "", { flag: "wx" });
  async function wait(name) {
    const end = performance.now() + 8000;
    while (!existsSync(resolve(dir, name))) {
      if (performance.now() >= end) throw new Error("missing " + name);
      await Bun.sleep(5);
    }
  }
  return {
    provider: { id: "p", models() { return { demo: {} }; } },
    auth: {
      provider: "p",
      same: () => true,
      methods: [{
        type: "oauth",
        authorize() {
          return {
            method: "auto",
            callback: () => ({
              type: "success",
              accountId: "seat-x",
              access: "fixture-private-old",
              refresh: "fixture-private-refresh",
            }),
          };
        },
      }],
      loader: get => ({
        baseURL: "https://local.invalid",
        async fetch(url) {
          const old = await get();
          if (url.endsWith("/hold-main")) {
            mark("d-main-ready");
            await wait("d-go");
            await client.auth.set({ path: { id: "p" }, body: { ...old, access: "fixture-private-next", refresh: "fixture-private-rot" } });
            return new Response("ok");
          }
          if (url.endsWith("/hold-dup")) {
            mark("d-dup-ready");
            await wait("d-go");
            await get();
            return new Response("ok");
          }
          return new Response("ok");
        },
      }),
    },
  };
};`);
  const { existsSync, writeFileSync } = await import("node:fs");
  const { resolve } = await import("node:path");
  const waitMark = async (name: string) => {
    const end = performance.now() + 8000;
    while (!existsSync(resolve(s.dir, name))) {
      if (performance.now() >= end) throw new Error("missing " + name);
      await Bun.sleep(5);
    }
  };
  const h = await s.host(12000);
  h.send({ v: "1", method: "providers", id: 2 });
  const p = (await h.until("providers")).providers[0]!;
  let id = 3;
  const callMain = fetch(id++, p, 0, "/hold-main", { model: "demo" });
  const callDup = fetch(id++, p, 1, "/hold-dup", { model: "demo" });
  h.send(callMain);
  h.send(callDup);
  await Promise.all([waitMark("d-main-ready"), waitMark("d-dup-ready")]);
  h.send({ v: "1", method: "authorize", id: id++, params: {
    provider: "p", account: "p", binding: p.accounts[0]!.binding, proxy: "direct", index: 0, inputs: {},
  } });
  const ch = await h.until("challenge");
  h.send({ v: "1", method: "callback", id: id++, handle: ch.handle, reply: "auto" });
  const prep = await h.until("prepared");
  h.auth.paused = true;
  const commitId = id++;
  h.send({ v: "1", method: "commitLogin", id: commitId, handle: prep.handle });
  const loginSave = await h.auth.until("saveAuth");
  expect(Object.keys(loginSave.change.expected).sort()).toEqual(["p", "p#dup"]);
  h.auth.finish(loginSave, "unknown");
  h.auth.paused = false;
  expect(await h.until("error")).toMatchObject({ id: commitId, code: "auth_unknown" });
  writeFileSync(resolve(s.dir, "d-go"), "");
  const results = new Map<number, string>();
  while (results.size < 2) {
    const f = await h.until("end", "error");
    if (f.id === callMain.id || f.id === callDup.id) results.set(f.id, f.type === "error" ? f.code : "end");
  }
  expect(results.get(callMain.id)).toBe("account_changed");
  expect(results.get(callDup.id)).toBe("account_changed");
  expect(s.read()).toEqual(initial);
  h.send({ v: "1", method: "shutdown", id });
  await h.stopped();
}, 15000);

test("new binding renews without expired notice while stale generation renewal is still pending", async () => {
  await using s = new Sandbox();
  const oauthInitial = {
    p: { type: "oauth", refresh: "fixture-private-refresh", access: "fixture-private-old", expires: 1, accountId: "seat-x" },
  };
  s.save(oauthInitial);
  s.plugin("p", `import { appendFileSync } from "node:fs";
import { resolve } from "node:path";
export default () => {
  const dir = process.cwd();
  return {
    provider: { id: "p", models() { return { demo: {} }; } },
    auth: {
      provider: "p",
      same: () => true,
      methods: [{
        type: "oauth",
        authorize() {
          return {
            method: "auto",
            callback: () => ({
              type: "success",
              accountId: "seat-x",
              access: "fixture-private-old",
              refresh: "fixture-private-refresh",
              expires: 1,
            }),
          };
        },
      }],
      async refresh(stored) {
        appendFileSync(resolve(dir, "refresh-calls"), "1\\n");
        return {
          ...stored,
          access: "fixture-private-renewed",
          refresh: "fixture-private-rotated",
          expires: 4102444800000,
        };
      },
      loader: get => ({
        baseURL: "https://local.invalid",
        async fetch() {
          const cur = await get();
          if (cur.access !== "fixture-private-renewed") {
            throw Object.assign(new Error("vendor-401-unrenewed"), { signIn: "expired" });
          }
          return new Response(cur.access);
        },
      }),
    },
  };
};`);
  const { existsSync, readFileSync } = await import("node:fs");
  const { resolve } = await import("node:path");
  const h = await s.host(12000);
  let id = 2;
  h.send({ v: "1", method: "providers", id: id++, inventory: true });
  const beforeProv = (await h.until("providers")).providers[0]!;
  // Prepare same-byte OAuth re-login.
  h.send({ v: "1", method: "authorize", id: id++, params: {
    provider: "p", account: "p", binding: beforeProv.accounts[0]!.binding, proxy: "direct", index: 0, inputs: {},
  } });
  const ch = await h.until("challenge");
  h.send({ v: "1", method: "callback", id: id++, handle: ch.handle, reply: "auto" });
  const prep = await h.until("prepared");
  // Hold commitLogin so saveLogin holds lockRenew on "p".
  h.auth.paused = true;
  const commitId = id++;
  h.send({ v: "1", method: "commitLogin", id: commitId, handle: prep.handle });
  const loginSave = await h.auth.until("saveAuth");
  // Start old-generation fetch while saveLogin holds lockRenew.
  const oldFetch = fetch(id++, beforeProv, 0, "/call", { model: "demo" });
  h.send(oldFetch);
  expect((await h.until("renewing")).count).toBe(1);
  // Hold reserveAuth replies so old-generation flight stays pending after re-login releases lockRenew.
  h.auth.pauseReservations = true;
  h.auth.finish(loginSave);
  h.auth.paused = false;
  await h.until("saved");
  h.send({ v: "1", method: "providers", id: id++, inventory: true });
  const afterProv = (await h.until("providers")).providers[0]!;
  expect(afterProv.accounts[0]!.binding).not.toBe(beforeProv.accounts[0]!.binding);
  // Wait for old-generation task to reach reserveAuth (proving its flight is still pending).
  const oldReserve = await h.auth.until("reserveAuth");
  expect(oldReserve.id).toBe(oldFetch.id);
  // Start new-generation fetch with fresh binding while old-generation task is still pending.
  const newFetch = fetch(id++, afterProv, 0, "/call", { model: "demo" });
  h.send(newFetch);
  // Barrier: let Bun process newFetch before releasing oldReserve.
  const pingId = id++;
  h.send({ v: "1", method: "ping", id: pingId });
  for (;;) {
    const f = await h.until("pong", "error");
    if (f.type === "pong" && f.id === pingId) break;
  }
  // Now deny oldReserve (as Rust Scope::reserve does for stale seat_gen) and allow new reservations.
  h.auth.pauseReservations = false;
  h.auth.grant(oldReserve, false);
  const outcomes = new Map<number, string>();
  const record = (f: { type: string; id?: number; code?: string }) => {
    if ((f.type === "end" || f.type === "error") && (f.id === oldFetch.id || f.id === newFetch.id)) {
      outcomes.set(f.id, f.type === "error" ? `error:${f.code}` : "end");
    }
  };
  for (const f of h.seen) record(f as { type: string; id?: number; code?: string });
  while (outcomes.size < 2) {
    record(await h.until("end", "error"));
  }
  const newBody = h.seen
    .filter(f => f.type === "chunk")
    .filter(f => f.id === newFetch.id)
    .map(f => Buffer.from(f.data, "base64").toString())
    .join("");
  const expiredNotices = h.seen.filter(f => f.type === "signIn" && f.said === "expired");
  const renewSaves = h.auth.seen.filter(f => f.type === "saveAuth" && f.kind === "renew");
  const calls = existsSync(resolve(s.dir, "refresh-calls"))
    ? readFileSync(resolve(s.dir, "refresh-calls"), "utf8").trim().split(/\r?\n/).filter(Boolean)
    : [];
  h.send({ v: "1", method: "shutdown", id });
  await h.stopped();
  expect(outcomes.get(oldFetch.id)).toBe("error:cancelled");
  expect(outcomes.get(newFetch.id)).toBe("end");
  expect(newBody).toBe("fixture-private-renewed");
  expect(calls).toHaveLength(1);
  expect(renewSaves.map(f => f.id)).toEqual([newFetch.id]);
  expect(expiredNotices).toEqual([]);
  expect(s.read().p).toMatchObject({ access: "fixture-private-renewed", refresh: "fixture-private-rotated" });
}, 15000);
