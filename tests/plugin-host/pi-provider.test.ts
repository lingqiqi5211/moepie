import { expect, test } from "bun:test";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { inspectPi, loadPi } from "../../plugin-host/src/pi-loader.ts";
import type { Form, LoginRequest, Provider } from "../../plugin-host/src/wire.ts";
import { Sandbox } from "./hosts.ts";
import { localPi } from "./local-pi.ts";

const key = (value: string) => ({ type: "api", key: "fixture-private-" + value, metadata: { custom: 1 } });
const original = { localpi: { type: "oauth", access: "fixture-private-old", refresh: "fixture-private-refresh", expires: 1, flag: true },
  "localpi#two": key("two"), native: key("native"), foreign: key("foreign") };
type Host = Awaited<ReturnType<Sandbox["host"]>>;
function request(h: Host, p: Provider, id: number, slot: number, action = "hello", model = p.models[0]!.id) {
  const target = p.accounts[slot]!;
  const body = JSON.stringify({ model, stream: false, messages: [{ role: "user", content: action }] });
  h.send({ v: "1", id, method: "fetch", params: { provider: p.id, account: target.key, binding: target.binding, model,
    path: "/v1/messages", method: "POST", session: "test", headers: {}, proxy: "direct" }, window: 524288,
    body: Buffer.from(body).toString("base64") });
}
async function providers(h: Host, id: number) {
  h.send({ v: "1", id, method: "providers" });
  return (await h.until("providers")).providers;
}
async function results(h: Host, n: number) {
  const before = h.seen.length;
  for (let i = 0; i < n; i++) await h.until("end");
  return new Map(h.seen.slice(before).filter(f => f.type === "chunk").map(f => {
    const data = Buffer.from(f.data, "base64").toString();
    expect(data).not.toContain("fixture-private");
    return [f.id, JSON.parse(data)];
  }));
}

test("Pi is a local capability, mixed registrations and simultaneous seats keep separate credentials", async () => {
  await using box = new Sandbox();
  box.save(original);
  localPi(box);
  box.plugin("other", "export default () => ({auth:{provider:'opencode'}})");
  const host = await box.host();
  const all = await providers(host, 2);
  expect(all.map(p => p.id)).toEqual(["localpi", "native", "opencode"]);
  const pi = all[0]!, native = all[1]!;
  expect(pi.methods[0]?.label).toBe("Sign in with Local Pi");
  expect(native.methods[0]?.type).toBe("api");
  expect(pi.models.map(m => m.id)).toEqual(["think", "signed"]);
  expect(pi.models[0]).toMatchObject({ image: true, reasoning: true, variants: ["low", "high"], context: 100000,
    output: 8000, npm: "@ai-sdk/anthropic" });
  request(host, pi, 3, 1);
  request(host, pi, 4, 0);
  request(host, native, 5, 0);
  const replies = await results(host, 3);
  expect([3,4,5].map(id => replies.get(id).content[0].text)).toEqual(["two", "fresh", "native"]);
  expect(box.read()).toEqual({ ...original, localpi: { ...original.localpi, access: "fixture-private-fresh", expires: 4102444800000 } });
  expect(box.read(".bak")).toEqual(original);
  expect(existsSync(join(box.dir, "pi", "auth.json"))).toBe(false);
  host.send({ v: "1", method: "shutdown", id: 6 }); await host.stopped();
});

test("Pi retains separate refreshed model lists and requests for both seats", async () => {
  await using box = new Sandbox();
  box.save({ localpi: key("pro"), "localpi#two": key("basic") });
  localPi(box, "seat-models");
  const host = await box.host();
  const [pi] = await providers(host, 2);
  expect(pi!.accounts.map(account => account.models)).toEqual([["pro-model"], ["basic-model"]]);
  request(host, pi!, 3, 0, "hello", "pro-model");
  request(host, pi!, 4, 1, "hello", "basic-model");
  const replies = await results(host, 2);
  const heads = host.seen.filter(frame => frame.type === "head");
  expect([3, 4].map(id => heads.find(head => head.id === id)?.status)).toEqual([200, 200]);
  expect([3, 4].map(id => replies.get(id).content[0].text)).toEqual(["pro", "basic"]);
  request(host, pi!, 5, 1, "hello", "pro-model");
  expect((await results(host, 1)).get(5).error.type).toBe("not_found_error");
  host.send({ v: "1", method: "shutdown", id: 6 }); await host.stopped();
});

test("Pi can retry a rejected new session on the next list", async () => {
  await using box = new Sandbox();
  box.save({ localpi: key("pro") });
  localPi(box, "retry-session");
  const host = await box.host();
  const [failed] = await providers(host, 2);
  expect(failed!.fellBack).toBe(true);
  const [retried] = await providers(host, 3);
  expect(retried!.fellBack).toBe(false);
  expect(retried!.models.map(model => model.id)).toContain("signed");
  host.send({ v: "1", method: "shutdown", id: 4 }); await host.stopped();
});

test("Pi modify exceptions unlock, late capabilities expire, edit and delete touch only one slot", async () => {
  await using box = new Sandbox();
  box.save(original);
  localPi(box);
  const host = await box.host();
  const [pi] = await providers(host, 2);
  request(host, pi!, 3, 1, "late");
  await results(host, 1);
  const marker = join(box.dir, "late");
  for (let i = 0; i < 100 && !existsSync(marker); i++) await Bun.sleep(10);
  expect(readFileSync(marker, "utf8")).toBe("4");
  request(host, pi!, 4, 1, "throw");
  expect((await results(host, 1)).get(4).error.type).toBe("api_error");
  const before = box.read();
  request(host, pi!, 5, 1, "edit");
  expect((await results(host, 1)).get(5).content[0].text).toBe("saved");
  expect(box.read()).toEqual({ ...before, "localpi#two": key("edited") });
  expect(box.read(".bak")).toEqual(before);
  const after = await providers(host, 6);
  request(host, after[0]!, 7, 1, "drop");
  await results(host, 1);
  delete before["localpi#two"];
  expect(box.read()).toEqual(before);
  host.send({ v: "1", method: "shutdown", id: 8 }); await host.stopped();
});

test("Pi OAuth adds two independent slots and can sign out one after reopening", async () => {
  await using box = new Sandbox();
  box.save({ foreign: original.foreign });
  localPi(box);
  const host = await box.host();
  let id = 1;
  const send = (msg: LoginRequest) => host.send({ v: "1", id: ++id, ...msg });
  const slots: string[] = [];
  for (const team of ["blue", "yellow"]) {
    const params: Form = { provider: "localpi", account: "", binding: "", index: 0, inputs: {}, proxy: "direct",
      attempt: `pi-${host.pid}-${Date.now()}-${crypto.randomUUID().replaceAll("-", "")}` };
    for (const answer of ["cn", team]) {
      send({ method: "prompt", params });
      const { question } = await host.until("prompt");
      expect(question).not.toBeNull();
      params.inputs[question!.key] = answer;
    }
    send({ method: "prompt", params });
    expect((await host.until("prompt")).question).toBeNull();
    send({ method: "authorize", params });
    const { handle } = await host.until("challenge");
    send({ method: "callback", handle, reply: { callbackUrl: "https://app.invalid/done?state=ok&code=good" } });
    const ready = await host.until("prepared");
    const before = box.read();
    send({ method: "commitLogin", handle: ready.handle });
    const { account } = await host.until("saved");
    expect(Object.hasOwn(before, account)).toBe(false);
    expect(box.read(".bak")).toEqual(before);
    expect(box.read()).toMatchObject({ ...before, [account]: { accountId: team, access: `fixture-private-${team}` } });
    slots.push(account);
  }
  const [published] = await providers(host, ++id);
  for (const account of slots) {
    const slot = published!.accounts.findIndex(row => row.key === account);
    expect(slot).toBeGreaterThanOrEqual(0);
    request(host, published!, ++id, slot);
  }
  const replies = await results(host, 2);
  expect([replies.get(id - 1).content[0].text, replies.get(id).content[0].text]).toEqual(["blue", "yellow"]);
  host.send({ v: "1", method: "shutdown", id: ++id });
  await host.stopped();

  const reopened = await box.host();
  const [again] = await providers(reopened, 2);
  const yellow = again!.accounts.find(row => row.key === slots[1])!;
  const before = box.read();
  reopened.send({ v: "1", id: 3, method: "signOut", params: {
    provider: "localpi", account: yellow.key, binding: yellow.binding, proxy: "direct",
  } });
  await reopened.until("ack");
  expect(box.read(".bak")).toEqual(before);
  delete before[yellow.key];
  expect(box.read()).toEqual(before);
  const [remaining] = await providers(reopened, 4);
  expect(remaining!.accounts.map(row => row.key)).toEqual([slots[0]!]);
  request(reopened, remaining!, 5, 0);
  expect((await results(reopened, 1)).get(5).content[0].text).toBe("blue");
  expect(existsSync(join(box.dir, "pi", "auth.json"))).toBe(false);
  reopened.send({ v: "1", method: "shutdown", id: 6 });
  await reopened.stopped();
});

test("known shared-file releases are refused before import, including explicit entries", async () => {
  await using box = new Sandbox();
  const initial = { ...original, zcode: key("zcode"), cursor: key("cursor"), "cursor#second": key("cursor-other") };
  box.save(initial);
  const home = join(box.dir, "pi");
  const mirror = join(home, "auth.json");
  mkdirSync(home);
  writeFileSync(mirror, "synthetic legacy mirror");
  localPi(box);

  const marker = join(box.dir, "unexpected-import");
  const expected = new Map<string, string>();
  for (const { name, version, main, capability } of [
    { name: "pi-zcode", version: "0.1.4", main: "src/index.ts", capability: "requires a shared Pi auth.json" },
    { name: "@rahularya01/pi-cursor", version: "1.4.39", main: "dist/index.js", capability: "uses shared Pi auth.json and system credentials" },
  ]) {
    const dir = join(box.dir, "blocked", name);
    const entry = join(dir, main);
    mkdirSync(dirname(entry), { recursive: true });
    writeFileSync(join(dir, "package.json"), JSON.stringify({ name, version, main, pi: { extensions: [main] } }));
    writeFileSync(entry, `await Bun.write(${JSON.stringify(marker)}, "ran"); export default () => ({});`);
    const targets = [[`${name} package`, dir], [`${name} entry`, entry], [`${name} entry directory`, dirname(entry)]] as [string, string][];
    if (process.platform === "win32") targets.push([`${name} uppercase entry`, join(dir, main.toUpperCase())]);
    for (const [label, target] of targets) {
      box.register(label, target);
      expected.set(label, `${name}@${version} ${capability}. This host cannot isolate its accounts. Saved sign-ins were kept.`);
    }
    if (name === "pi-zcode") {
      const loose = join(dir, "loose.ts");
      writeFileSync(loose, "export default () => ({ auth: { provider: 'loose' } });");
      box.register("loose file beside the package", loose);
    }
  }

  for (const [i, [label, path]] of ([
    ["resolved Pi file", "src/index.ts"],
    ["resolved Pi package", ""],
    ["resolved Pi entry directory", "src"],
  ] as const).entries()) {
    const redirected = join(box.dir, `redirected-${i}`);
    mkdirSync(redirected);
    writeFileSync(join(redirected, "package.json"), JSON.stringify({ name: `fixture-redirected-${i}`, pi: {} }));
    writeFileSync(join(redirected, "fixture-entries.json"), JSON.stringify([join(box.dir, "blocked", "pi-zcode", path)]));
    box.register(label, redirected);
    expected.set(label, "pi-zcode@0.1.4 requires a shared Pi auth.json. This host cannot isolate its accounts. Saved sign-ins were kept.");
  }

  const other = join(box.dir, "other");
  mkdirSync(other);
  writeFileSync(join(other, "package.json"), JSON.stringify({ name: "pi-zcode", version: "0.1.5", main: "index.ts", pi: {} }));
  const compatible = join(other, "index.ts");
  writeFileSync(compatible, `import { createEventBus } from "@earendil-works/pi-coding-agent";
    export default pi => { createEventBus(); pi.registerProvider("compatible", { models: [] }); };`);
  box.register("a different release", compatible);

  const host = await box.host(undefined, false, [...expected.keys()]);
  const started = host.seen.find(frame => frame.type === "initialized")!;
  expect(started.plugins.filter(p => !p.ok).map(p => [p.piIncompatibility, p.reason])).toEqual(
    [...expected.values()].map(reason => [reason.split(" ")[0], reason]),
  );
  const all = await providers(host, 2);
  expect(all.map(p => p.id)).toEqual(["localpi", "native", "loose", "compatible"]);
  expect(all[0]!.accounts.map(row => row.key)).toEqual(["localpi", "localpi#two"]);
  expect(existsSync(marker)).toBe(false);
  // The usable Pi fixture renews its first slot. The held releases keep
  // every slot and the legacy mirror stays outside the runtime.
  expect(box.read()).toEqual({ ...initial, localpi: { ...original.localpi, access: "fixture-private-fresh", expires: 4102444800000 } });
  expect(box.read(".bak")).toEqual(initial);
  expect(readFileSync(mirror, "utf8")).toBe("synthetic legacy mirror");
  host.send({ v: "1", method: "shutdown", id: 3 });
  await host.stopped();
});

test("Pi detection recognizes package forms and missing runtime never installs", async () => {
  await using box = new Sandbox();
  const target = join(box.dir, "package");
  mkdirSync(target);
  for (const meta of [{ pi: {} }, { keywords: ["pi-package"] }, { peerDependencies: { "@mariozechner/pi-coding-agent": "*" } }]) {
    writeFileSync(join(target, "package.json"), JSON.stringify(meta));
    expect(inspectPi(target)).toEqual({ pi: true });
  }
  const old = process.env.PI_CODING_AGENT_DIR;
  try { await expect(loadPi(target, box.dir)).rejects.toThrow("Pi runtime unavailable"); }
  finally {
    if (old === undefined) delete process.env.PI_CODING_AGENT_DIR;
    else process.env.PI_CODING_AGENT_DIR = old;
  }
  expect(existsSync(join(box.dir, "node_modules"))).toBe(false);
});
