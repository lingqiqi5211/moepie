import { expect, test } from "bun:test";
import { existsSync, writeFileSync } from "node:fs";
import type { Form, LoginRequest } from "../../plugin-host/src/wire.ts";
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
  const other = await login(host, send)({ ...form({ name: "different" }), binding, account: "local" });
  box.save({ unrelated: true });
  send({ method: "commitLogin", handle: other.handle });
  expect((await host.until("error")).code).toBe("account_changed");
  expect(box.read()).toEqual({ unrelated: true });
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
