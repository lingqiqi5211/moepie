import { expect, test } from "bun:test";
import { createHash } from "node:crypto";
import { existsSync, readFileSync, statSync, unlinkSync, utimesSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import type { Form, LoginRequest, WriteGuard } from "../../plugin-host/src/wire.ts";
import { Sandbox } from "./hosts.ts";

const fixture = `
import { existsSync, readFileSync, writeFileSync } from 'node:fs';
export default async ({ client, magpie }) => ({ auth: {
  provider: 'local',
  same(a, b) {
    if (existsSync('plugin-auth.json.lock')) throw Error('lock');
    if (a.uid === 'race') {
      const all = JSON.parse(readFileSync('plugin-auth.json','utf8'));
      all.local = { type: 'api', key: 'fixture-private-new' };
      writeFileSync('plugin-auth.json', JSON.stringify(all));
      return true;
    }
    if (a.force) { const same = a.uid === b.uid; a.access = b.access = 'changed'; return same; }
    if (a.split) return false;
  },
  methods: [{type:'api'}, {
    type:'oauth', prompts:[
      {type:'select',key:'where',message:'Where?',options:[{value:'work',label:'Work'}]},
      {type:'text',key:'name',message:'Team?',when:{key:'where',op:'eq',value:'work'},validate:v=>!v?'fixture-private-invalid':null},
      {type:'text',key:'extra',condition:i=>i.where==='other'}
    ],
    authorize(inputs) {
      console.error('fixture-private-input');
      const slot = magpie.account('local');
      return { method:'code', opened:true, instructions:'Paste the code',
        url:'https://login.invalid/auth?state=ok&redirect_uri=https%3A%2F%2Fclient.invalid%2Fdone',
        async callback(code) {
          if (code === 'bad') throw Error('fixture-private-error');
          if (code === 'wait') {
            magpie.load('local',{ waiting:1 });
            while (!existsSync('release')) await Bun.sleep(3);
            magpie.load('local',{ finished:1 });
          }
          if (code === 'set') await client.auth.set({id:'local',body:{type:'api',key:'fixture-private-leaked'}});
          if (magpie.account('local') !== slot) throw Error('wrong account');
          return { type:'success', ...(inputs.other ? {provider:'other'} : {}), accountId:inputs.name, uid:inputs.uid,
            force:!!inputs.force, split:!!inputs.split, extra:{x:1}, refresh:'fixture-private-refresh', access:'fixture-private-' + code, expires:0 };
        }
      };
    }
  }, {type:'api',keyless:true,authorize:()=>({type:'success',key:'fixture-private-auto'})},
     {type:'oauth',ask:i=>i.name?null:{type:'text',key:'name',message:'name'},authorize(i){
       if(i!==undefined) throw Error('unexpected inputs');
       return {method:'auto', callback:()=>({type:'success',access:'fixture-private-auto'})};
     }}]
} });`;

function sandbox() {
  const box = new Sandbox();
  box.plugin("local", fixture);
  return box;
}

type Host = Awaited<ReturnType<Sandbox["host"]>>;
function sender(h: Host) {
  let id = 1;
  return (request: LoginRequest | { method: "providers" | "retireLogins" | "shutdown" | "ping" }) => {
    h.send({ v: "1", id: ++id, ...request });
    return id;
  };
}
function form(inputs: Form["inputs"] = {}, index = 1): Form {
  return { provider: "local", index, account: "", binding: "", inputs, proxy: "direct" };
}
function login(host: Host, send: ReturnType<typeof sender>) {
  return async (params: Form, code = "good") => {
    send({ method: "authorize", params });
    const challenge = await host.until("challenge");
    send({ method: "callback", handle: challenge.handle, reply: { code } });
    const prepared = await host.until("prepared");
    expect(prepared.handle).not.toBe(challenge.handle);
    return prepared;
  };
}

test("prompt conditions and private validation, callback state, redirect and single consumption", async () => {
  await using box = sandbox();
  const host = await box.host(), send = sender(host);
  for (const [params, key] of [[form(), "where"], [form({ where: "work" }), "name"], [form({ where: "other" }), "extra"],
      [form({ where: "home" }), undefined], [form({}, 3), "name"]] as const) {
    send({ method: "prompt", params });
    expect((await host.until("prompt")).question?.key).toBe(key);
  }
  send({ method: "validate", params: form(), field: "name", value: "" });
  expect((await host.until("validated")).valid).toBe(false);
  const callbackUrl = "https://client.invalid/done?code=good&state=ok";
  for (const bad of [callbackUrl + "&state=ok", callbackUrl + "&code=two", callbackUrl + "#fragment",
      callbackUrl.replace("ok", "other"), callbackUrl.replace("done", "start"), callbackUrl.replace("client", "other")]) {
    send({ method: "authorize", params: form() });
    const { handle, opened, paste } = await host.until("challenge");
    expect(opened && paste).toBe(true);
    send({ method: "callback", handle, reply: { callbackUrl: bad } });
    expect((await host.until("error")).code).toBe("invalid_request");
    send({ method: "callback", handle, reply: { callbackUrl } });
    expect((await host.until("error")).code).toBe("invalid_state");
  }
  send({ method: "authorize", params: form({ name: "demo" }) });
  const { handle } = await host.until("challenge");
  send({ method: "callback", handle, reply: { callbackUrl } });
  const pending = await host.until("prepared");
  expect(existsSync(box.file)).toBe(false);
  send({ method: "commitLogin", handle });
  expect((await host.until("error")).code).toBe("invalid_state");
  send({ method: "commitLogin", handle: pending.handle });
  expect((await host.until("saved")).account).toBe("local");
  expect(box.read().local).toMatchObject({ accountId: "demo", access: "fixture-private-good", extra: { x: 1 } });
  send({ method: "commitLogin", handle: pending.handle });
  expect((await host.until("error")).code).toBe("invalid_state");
  send({ method: "shutdown" }); await host.stopped();
});

test("reject cross-provider writes, hooks writing early, thrown secrets, cancellation during exchange and retirement", async () => {
  await using box = sandbox();
  const host = await box.host(), send = sender(host);
  for (const [code, reason] of [["good", "refused"], ["bad", "interrupted"], ["set", "account_changed"]] as const) {
    send({ method: "authorize", params: form({ other: "1" }) });
    const { handle } = await host.until("challenge");
    send({ method: "callback", handle, reply: { code } });
    expect((await host.until("error")).code).toBe(reason);
  }
  send({ method: "authorize", params: form() });
  const { handle } = await host.until("challenge");
  send({ method: "callback", handle, reply: { code: "wait" } });
  expect((await host.until("load")).loads.waiting).toBe(1);
  send({ method: "cancelLogin", handle }); await host.until("ack");
  writeFileSync(box.dir + "/release", "");
  expect((await host.until("load")).loads.finished).toBe(1);
  expect((await host.until("error")).code).toBe("invalid_state");
  const pending = await login(host, send)(form());
  send({ method: "retireLogins" });
  send({ method: "commitLogin", handle: pending.handle });
  expect((await host.until("error")).code).toBe("invalid_state");
  expect(existsSync(box.file)).toBe(false);
  expect(host.seen.some(x => x.type === "auth")).toBe(false);
  send({ method: "shutdown" }); await host.stopped();
});

test("re-login favors its own stable slot and removes only explicit duplicates in one backup-preserving edit", async () => {
  await using box = sandbox();
  const prior = (accountId: string, uid: string) => ({ type: "oauth", accountId, uid, access: "old" });
  box.save({ local: prior("new", "u1"), "local#b": prior("old", "u1"), "local#c": prior("old", "u2") });
  const host = await box.host(), send = sender(host);
  send({ method: "providers" });
  const binding = (await host.until("providers")).providers[0]!.accounts[1]!.binding;
  const target = { ...form({ name: "new", uid: "u1", force: "1" }), binding, account: "local#b" };
  const pending = await login(host, send)(target);
  expect(pending.account).toBe("local#b");
  const concurrent = { ...box.read(), foreign: { x: [1] }, "local#c": prior("updated", "u2") };
  box.save(concurrent);
  send({ method: "commitLogin", handle: pending.handle }); await host.until("saved");
  expect(box.read(".bak")).toEqual(concurrent);
  expect(box.read()).toEqual({ "local#b": expect.objectContaining({ accountId: "old", access: "fixture-private-good" }),
    "local#c": concurrent["local#c"], foreign: { x: [1] } });
  send({ method: "shutdown" }); await host.stopped();
});

test("different UID, shared UID, renamed ID and explicit negative identity", async () => {
  await using box = sandbox();
  box.save({ local: { type: "oauth", uid: "domain", accountId: "phone" } });
  const host = await box.host(), send = sender(host);
  const sign = async (name: string, uid: string, split = "") => {
    const { handle } = await login(host, send)(form({ name, uid, split }));
    send({ method: "commitLogin", handle }); return (await host.until("saved")).account;
  };
  expect(await sign("domain", "domain")).toBe("local");
  expect(box.read().local.accountId).toBe("phone");
  const a = await sign("pat", "a");
  expect(await sign("pat", "b")).not.toBe(a);
  expect(await sign("pat", "a")).toBe(a);
  expect(await sign("pat", "a", "1")).not.toBe(a);
  expect(await sign("ann", "shared")).not.toBe(await sign("bob", "shared"));
  send({ method: "shutdown" }); await host.stopped();
});

test("Existing accepts the same anonymous key or verified identity and refuses a different anonymous key", async () => {
  await using box = new Sandbox();
  box.plugin("local", `export default () => ({ auth:{ provider:'local', methods:[{type:'api'}],
      same(a,b) { if (a.metadata?.team === 'known' && b.key === 'fixture-private-same') return true; }
    } });`);
  const nonce = "3d49d2cd-bf1d-4af1-8bd3-63e52b54b142";
  const before = { type: "api", key: "fixture-private-same", __moepieSeat: nonce };
  box.save({ local: before });
  const host = await box.host(), send = sender(host);
  send({ method: "providers" });
  const initial = (await host.until("providers")).providers[0]!.accounts[0]!;
  const target = { ...form({}, 0), account: "local", binding: initial.binding };
  send({ method: "apiKey", params: target, key: "fixture-private-unverified" });
  await expect(host.until("prepared")).rejects.toThrow("Unexpected host error: account_changed");
  expect(box.read()).toEqual({ local: before });
  send({ method: "apiKey", params: target, key: before.key });
  send({ method: "commitLogin", handle: (await host.until("prepared")).handle });
  expect((await host.until("saved")).account).toBe("local");
  expect(box.read().local).toEqual(before);
  send({ method: "apiKey", params: target, key: before.key });
  await expect(host.until("prepared")).rejects.toThrow("Unexpected host error: account_changed");
  const renewed = host.seen.find(frame => frame.type === "signIn" && frame.said === "renewed");
  expect(renewed?.type === "signIn" && renewed.proof?.seat).toBe(initial.seat);
  send({ method: "providers" });
  const current = (await host.until("providers")).providers[0]!.accounts[0]!;
  expect(current.binding).not.toBe(initial.binding);
  expect(current.seat).toBe(initial.seat);
  send({ method: "apiKey", params: { ...target, binding: current.binding, inputs: { team: "known" } }, key: "fixture-private-verified" });
  send({ method: "commitLogin", handle: (await host.until("prepared")).handle });
  expect((await host.until("saved")).account).toBe("local");
  expect(box.read().local).toMatchObject({ key: "fixture-private-verified", __moepieSeat: nonce });
  send({ method: "apiKey", params: form({}, 0), key: "fixture-private-unverified" });
  send({ method: "commitLogin", handle: (await host.until("prepared")).handle });
  expect((await host.until("saved")).account).not.toBe("local");
  expect(box.read().local).toMatchObject({ key: "fixture-private-verified", __moepieSeat: nonce });
  send({ method: "shutdown" }); await host.stopped();
});

test("Existing refuses a different identity even when the plugin allows only one slot", async () => {
  await using box = new Sandbox();
  box.plugin("local", `export default () => ({ auth:{ provider:'local', single:true, methods:[{
    type:'oauth', prompts:[{type:'text', key:'name', message:'Name'}],
    authorize({name}) { return {method:'auto', callback:()=>({type:'success', accountId:name,
      refresh:'fixture-private-refresh',access:'fixture-private-access'})}; }
    }] } });`);
  const nonce = "3d49d2cd-bf1d-4af1-8bd3-63e52b54b142";
  const before = { type: "oauth", accountId: "alice", refresh: "fixture-private-old", __moepieSeat: nonce };
  box.save({ local: before });
  const host = await box.host(), send = sender(host);
  send({ method: "providers" });
  const { binding } = (await host.until("providers")).providers[0]!.accounts[0]!;
  const authorize = async (name: string) => {
    send({ method: "authorize", params: { ...form({ name }, 0), account: "local", binding } });
    send({ method: "callback", handle: (await host.until("challenge")).handle, reply: "auto" });
  };
  await authorize("bob");
  await expect(host.until("prepared")).rejects.toThrow("Unexpected host error: account_changed");
  expect(box.read().local).toEqual(before);
  await authorize("alice");
  send({ method: "commitLogin", handle: (await host.until("prepared")).handle });
  expect((await host.until("saved")).account).toBe("local");
  expect(box.read().local).toMatchObject({ accountId: "alice", access: "fixture-private-access", __moepieSeat: nonce });
  send({ method: "shutdown" }); await host.stopped();
});

test("recheck the initial target and matched slots even if a hook edits the file while comparing", async () => {
  await using box = sandbox();
  box.save({ local: { type: "oauth", uid: "first", accountId: "first" } });
  const host = await box.host(), send = sender(host);
  const attempt = await login(host, send)(form({ uid: "race" }));
  send({ method: "commitLogin", handle: attempt.handle });
  expect((await host.until("error")).code).toBe("account_changed");
  expect(box.read().local.key).toBe("fixture-private-new");
  send({ method: "providers" });
  const binding = (await host.until("providers")).providers[0]!.accounts[0]!.binding;
  send({ method: "apiKey", params: { ...form({}, 0), binding, account: "local" }, key: "fixture-private-new" });
  const other = await host.until("prepared");
  box.save({ unrelated: true });
  send({ method: "commitLogin", handle: other.handle });
  expect((await host.until("error")).code).toBe("account_changed");
  expect(box.read()).toEqual({ unrelated: true });
  expect(existsSync(box.file + ".bak")).toBe(false);
  send({ method: "shutdown" }); await host.stopped();
});

test("Existing rejects its old binding when the original slot bytes return before commit", async () => {
  await using box = sandbox();
  const before = { type: "api", key: "fixture-private-original" };
  box.save({ local: before });
  const original = readFileSync(box.file);
  const host = await box.host(), send = sender(host);
  send({ method: "providers" });
  const { binding } = (await host.until("providers")).providers[0]!.accounts[0]!;
  send({ method: "apiKey", params: { ...form({ team: "verified" }, 0), binding, account: "local" }, key: before.key });
  const { handle } = await host.until("prepared");

  box.save({ local: { ...before, key: "fixture-private-replacement" } });
  send({ method: "providers" });
  expect((await host.until("providers")).providers[0]!.accounts[0]!.binding).not.toBe(binding);
  writeFileSync(box.file, original);

  send({ method: "commitLogin", handle });
  await expect(host.until("saved")).rejects.toThrow("Unexpected host error: account_changed");
  expect(readFileSync(box.file)).toEqual(original);
  expect(existsSync(box.file + ".bak")).toBe(false);
  send({ method: "shutdown" }); await host.stopped();
});

test("API, keyless, auto OAuth and conditional sign-out", async () => {
  await using box = sandbox();
  const host = await box.host(), send = sender(host);
  for (const index of [0, 2, 3]) {
    const params = form({ email: "demo" }, index);
    if (index === 3) {
      send({ method: "authorize", params });
      send({ method: "callback", handle: (await host.until("challenge")).handle, reply: "auto" });
    } else send({ method: "apiKey", params, key: index ? "" : "fixture-private-manual" });
    const pending = await host.until("prepared");
    send({ method: "commitLogin", handle: pending.handle }); await host.until("saved");
    expect(box.read().local).toMatchObject(index === 3 ? { type: "oauth", refresh: "" }
      : { type: "api", key: index ? "fixture-private-auto" : "fixture-private-manual", metadata: { email: "demo" } });
    send({ method: "providers" });
    const binding = (await host.until("providers")).providers[0]!.accounts[0]!.binding;
    const target = { provider: "local", account: "local", binding, proxy: "direct" };
    send({ method: "signOut", params: target }); await host.until("ack");
    send({ method: "signOut", params: target }); expect((await host.until("error")).code).toBe("account_changed");
    expect(box.read()).toEqual({});
  }
  send({ method: "shutdown" }); await host.stopped();
});

function guarded(box: Sandbox, before = Date.now() + 5000): WriteGuard {
  const config = ["plugins.json", "plugins.json.bak", "settings.json", "v2/providers.json", "v2/gateway.json"].map(name => {
    const file = join(box.dir, name);
    return existsSync(file) ? createHash("sha256").update(readFileSync(file)).digest("hex") : null;
  });
  return { before, config };
}

test("a commit deadline crossed after taking the auth marker is a clean refusal", async () => {
  await using box = new Sandbox();
  box.plugin("local", `import { existsSync } from 'node:fs';
    export default () => {
      const now = Date.now;
      Date.now = () => now() + (existsSync('expire-on-lock') && existsSync('plugin-auth.json.lock') ? 60_000 : 0);
      return { auth: { provider: 'local', methods: [{ type: 'api' }] } };
    };`);
  box.save({ foreign: { preserve: [1, 2] } });
  const host = await box.host(), send = sender(host);
  send({ method: "apiKey", params: form({}, 0), key: "fixture-private-new" });
  const { handle } = await host.until("prepared");
  const guard = guarded(box, Date.now() + 30_000);
  writeFileSync(join(box.dir, "expire-on-lock"), "1");
  send({ method: "commitLogin", handle, guard });
  expect((await host.until("error")).code).toBe("invalid_state");
  expect(box.read()).toEqual({ foreign: { preserve: [1, 2] } });
  expect(existsSync(box.file + ".bak")).toBe(false);
  expect(existsSync(box.file + ".lock")).toBe(false);
  send({ method: "shutdown" });
  await host.stopped();
});

test("waiting writers recheck same-size same-mtime configuration, cancellation and deadlines under the lock", async () => {
  await using box = sandbox();
  box.save({ foreign: { preserve: [1,2] } });
  const setting = join(box.dir, "settings.json"), lock = box.file + ".lock";
  writeFileSync(setting, '{"proxy":"one"}');
  const time = new Date(1730000000000);
  utimesSync(setting, time, time);
  const before = statSync(setting);
  const host = await box.host(), send = sender(host);
  const held = async () => {
    send({ method: "ping" }); await host.until("pong");
    expect(readFileSync(lock, "utf8")).toBe("synthetic writer");
  };
  const prepared = async () => {
    send({ method: "apiKey", params: form({ email: "demo" }, 0), key: "fixture-private-new" });
    return (await host.until("prepared")).handle;
  };
  const beforeWrite = guarded(box);
  const handle = await prepared();
  writeFileSync(lock, "synthetic writer", { flag: "wx" });
  send({ method: "commitLogin", handle, guard: beforeWrite });
  await held();
  writeFileSync(setting, '{"proxy":"two"}');
  utimesSync(setting, time, time);
  expect(statSync(setting).size).toBe(before.size);
  expect(statSync(setting).mtimeMs).toBe(before.mtimeMs);
  unlinkSync(lock);
  expect((await host.until("error")).code).toBe("account_changed");
  expect(box.read()).toEqual({ foreign: { preserve: [1,2] } });
  expect(existsSync(box.file + ".bak")).toBe(false);

  const cancelled = await prepared();
  writeFileSync(lock, "synthetic writer", { flag: "wx" });
  send({ method: "commitLogin", handle: cancelled, guard: guarded(box) });
  await held();
  send({ method: "cancelLogin", handle: cancelled });
  await host.until("ack");
  unlinkSync(lock);
  expect(["invalid_state", "account_changed"]).toContain((await host.until("error")).code);
  expect(box.read()).toEqual({ foreign: { preserve: [1,2] } });

  const expired = await prepared();
  writeFileSync(lock, "synthetic writer", { flag: "wx" });
  send({ method: "commitLogin", handle: expired, guard: guarded(box, Date.now() + 750) });
  await held();
  expect((await host.until("error")).code).toBe("invalid_state");
  unlinkSync(lock);
  expect(box.read()).toEqual({ foreign: { preserve: [1,2] } });

  const savedHandle = await prepared();
  send({ method: "commitLogin", handle: savedHandle, guard: guarded(box) });
  await host.until("saved");
  send({ method: "cancelLogin", handle: savedHandle });
  expect((await host.until("error")).code).toBe("invalid_state");
  send({ method: "providers" });
  const { binding } = (await host.until("providers")).providers[0]!.accounts[0]!;
  const params = { ...form(), account: "local", binding };
  const { index: _, inputs: _inputs, ...target } = params;
  const saved = box.read(), backup = box.read(".bak");
  writeFileSync(lock, "synthetic writer", { flag: "wx" });
  send({ method: "signOut", params: target, guard: guarded(box, Date.now() + 750) });
  await held();
  expect((await host.until("error")).code).toBe("invalid_state");
  unlinkSync(lock);
  expect(box.read()).toEqual(saved);
  expect(box.read(".bak")).toEqual(backup);
  writeFileSync(lock, "synthetic writer", { flag: "wx" });
  const id = send({ method: "signOut", params: target, guard: guarded(box) });
  await held();
  host.send({ v: "1", id, method: "abort" });
  await held();
  unlinkSync(lock);
  expect(box.read()).toEqual(saved);
  expect(box.read(".bak")).toEqual(backup);
  send({ method: "signOut", params: target, guard: guarded(box) });
  await host.until("ack");
  expect(box.read()).toEqual({ foreign: { preserve: [1,2] } });
  send({ method: "shutdown" }); await host.stopped();
});
