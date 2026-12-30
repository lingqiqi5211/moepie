import { expect, test } from "bun:test";
import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { Sandbox } from "./hosts.ts";

const community = "@magpie-community/opencode-factory-auth";
const canonical = community + "@0.1.77";
const factory = `
const baseURL = 'https://factory-fixture.invalid/v1';
const npm = '@ai-sdk/openai-compatible';
export default async () => ({
  config(config) { config.provider.factory = { api: baseURL, npm }; },
  provider: { id:'factory', models: () => ({ 'fixture-model': { api: { id:'fixture-model', url:baseURL, npm } } }) },
  auth: {
  provider:'factory', methods:[{type:'api', label:'Use fixture key', keyless:true, authorize:() => ({type:'success', key:'fixture-private-one'})}],
  loader:get => ({baseURL, fetch: async () => {
    const auth = await get();
    return new Response(auth.key === 'fixture-private-one' ? 'one' : 'two');
  }}),
  usage: async get => {
    const auth = await get();
    if (auth.__moepiePackage !== undefined) throw Error('private metadata');
    return { plan: auth.key === 'fixture-private-one' ? 'one' : 'two' };
  }
} });`;
const unrelated = `
export default async () => ({ auth: {
  provider:'factory', methods:[{type:'api'}],
  usage: async get => { await get(); throw Error('wrong plugin'); }
} });`;

test("only the selected community package can use an imported seat", async () => {
  await using box = new Sandbox();
  box.save({ factory: { type: "api", key: "fixture-private-one", __moepiePackage: community },
    "factory#extra": { type: "api", key: "fixture-private-two", __moepiePackage: community } });
  const recognized = join(box.dir, "community.ts"), other = join(box.dir, "other.ts");
  writeFileSync(recognized, factory);
  writeFileSync(other, unrelated);
  box.register(canonical, recognized);
  // Even though it is loaded last, the other package cannot receive these seats.
  box.register("other", other);
  const host = await box.host();
  host.send({ v: "1", id: 2, method: "providers" });
  const [provider] = (await host.until("providers")).providers;
  expect(provider?.spec).toBe(canonical);
  expect(provider?.accounts.map(seat => seat.key)).toEqual(["factory", "factory#extra"]);
  let id = 3;
  for (const [i, seat] of provider!.accounts.entries()) {
    const params = { provider: "factory", account: seat.key, binding: seat.binding, proxy: "direct" } as const;
    const value = i === 0 ? "one" : "two";
    host.send({ v: "1", id: id++, method: "usage", params });
    expect((await host.until("usage")).reading.plan).toBe(value);
    const fetch = id++;
    host.send({ v: "1", id: fetch, method: "fetch", window: 524288, params: {
      ...params, method: "POST", model: "fixture-model", path: "/chat/completions", session: "retired", headers: {},
    }, body: Buffer.from('{"model":"fixture-model"}').toString("base64") });
    await host.until("end");
    const chunks = host.seen.flatMap(f => f.type === "chunk" && f.id === fetch ? [Buffer.from(f.data, "base64").toString()] : []);
    expect(chunks.join("")).toBe(value);
  }
  const first = provider!.accounts[0]!;
  host.send({ v: "1", id: id++, method: "apiKey", key: "", params: {
    provider: "factory", account: first.key, binding: first.binding, index: 0, inputs: {}, proxy: "direct",
  } });
  const { handle } = await host.until("prepared");
  host.send({ v: "1", id: id++, method: "commitLogin", handle });
  expect((await host.until("saved")).account).toBe(first.key);
  expect(box.read().factory.__moepiePackage).toBe(community);
  expect(box.read()["factory#extra"].key).toBe("fixture-private-two");
  expect(JSON.stringify(host.seen)).not.toContain("fixture-private");
});

test("reselecting after config failure drops previously eligible declarations", async () => {
  await using box = new Sandbox();
  box.save({ factory: { type: "api", key: "fixture-private-one", __moepiePackage: community } });
  box.plugin("other", `export default () => {
    const auth = { provider: 'initial' };
    return { auth, config() { auth.provider = 'factory'; } };
  }`);
  box.plugin("failed", `export default () => ({ config() { throw Error('config failed'); } })`);
  const host = await box.host(9000, false, ["failed"]);
  const init = host.seen.find(f => f.type === "initialized");
  expect(init?.plugins[0]).toEqual({ spec: "other", provides: [], ok: true, reason: null });
  host.send({ v: "1", id: 2, method: "providers" });
  expect((await host.until("providers")).providers).toEqual([]);
});

test("password prompts keep their type and pass private answers only to the login hook", async () => {
  await using box = new Sandbox();
  box.plugin("local", `
    const field = { type:'password', key:'pat', message:'Personal access token', placeholder:'pt-...',
      options:[{ label:'fixture-private-option', value:'fixture-private-option' }],
      validate: value => value.startsWith('pt-') ? undefined : 'fixture-private-invalid' };
    export default async () => ({ auth: { provider:'local', methods:[
      { type:'oauth', prompts:[field], authorize(inputs) {
        if (inputs.pat !== 'pt-fixture-private-input') throw Error('wrong input');
        return { method:'auto', callback:() => ({ type:'success', access:'fixture-private-result' }) };
      } },
      { type:'oauth', ask:() => field },
      { type:'oauth', prompts:[{...field, type:'unknown'}] },
      { type:'oauth', prompts:[{...field, key:''}] }
    ] } });`);
  const host = await box.host();
  let id = 2;
  const params = { provider: "local", index: 0, inputs: {}, proxy: "direct", account: "", binding: "" };
  for (const index of [0, 1]) {
    host.send({ v: "1", id: id++, method: "prompt", params: { ...params, index } });
    expect((await host.until("prompt")).question).toEqual({
      type: "password", key: "pat", message: "Personal access token", placeholder: "pt-...", options: [],
    });
  }
  for (const index of [2, 3]) {
    const request = id++;
    host.send({ v: "1", id: request, method: "prompt", params: { ...params, index } });
    await expect(host.until("prompt")).rejects.toThrow("Unexpected host error: invalid_request");
    expect(host.seen.at(-1)).toMatchObject({ type: "error", id: request, code: "invalid_request" });
  }
  const pat = "pt-fixture-private-input";
  for (const value of ["fixture-private-invalid", pat]) {
    host.send({ v: "1", id: id++, method: "validate", params, field: "pat", value });
    expect((await host.until("validated")).valid).toBe(value === pat);
  }
  const answered = { ...params, inputs: { pat } };
  host.send({ v: "1", id: id++, method: "prompt", params: answered });
  expect((await host.until("prompt")).question).toBeNull();
  host.send({ v: "1", id: id++, method: "authorize", params: answered });
  const { handle } = await host.until("challenge");
  host.send({ v: "1", id: id++, method: "callback", handle, reply: "auto" });
  const pending = await host.until("prepared");
  host.send({ v: "1", id: id++, method: "cancelLogin", handle: pending.handle });
  await host.until("ack");
  host.send({ v: "1", id: id++, method: "shutdown" });
  await host.stopped();
});

test("an unrelated factory cannot remove a retired seat and receives no binding", async () => {
  await using box = new Sandbox();
  box.save({ factory: { type: "api", key: "fixture-private-one", __moepiePackage: community } });
  box.plugin("other", unrelated);
  box.plugin("writer", `export default async ({ client }) => {
    await client.auth.remove({id:'factory'});
    return {};
  };`);
  const host = await box.host(9000, false, ["writer"]);
  host.send({ v: "1", id: 2, method: "providers" });
  expect((await host.until("providers")).providers).toEqual([]);
  expect(box.read().factory).toEqual({ type: "api", key: "fixture-private-one", __moepiePackage: community });
});
