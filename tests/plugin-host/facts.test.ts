import { expect, test } from "bun:test";
import { writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { Sandbox } from "./hosts.ts";
import { Context, type Hooks } from "../../plugin-host/src/context.ts";
import { configured, list, project } from "../../plugin-host/src/models.ts";
import { methods, reading, reward, switches } from "../../plugin-host/src/projection.ts";
import { providers } from "../../plugin-host/src/provider.ts";

const metadata = { demo: { name: "Metadata", npm: "original", models: { native: { id: "native", name: "Common",
  limit: { context: 64, input: 56, output: 8 }, modalities: { input: ["image"], output: ["audio"] },
  cost: { input: 3, cache_read: 0.25 }, temperature: false } } } };
function context() {
  const context = new Context({});
  context.config = { provider: { demo: { name: "Configured", npm: "compatible", models: {
    native: { disabled: true }, alias: { id: "native", name: "Alias", limit: { output: 16 } },
  } } }, modelsDev: metadata };
  const owner = { spec: "selected", hooks: { auth: { provider: "demo" } } };
  context.owners.set("demo", owner);
  context.plugins.push(owner);
  return context;
}

test("models.dev, config, selected hooks and disables apply in order", async () => {
  const ctx = context();
  let ignored = 0;
  ctx.plugins.push({ spec: "displaced", hooks: { auth: { provider: "demo" } } });
  ctx.plugins.push({ spec: "displaced", hooks: { provider: { id: "demo", models: async () => { ignored++; return {}; } } } });
  const hook: Hooks = { provider: { id: "demo", async models(info) {
    expect(info.name).toBe("Configured");
    return { ...info.models as object, old: { status: "deprecated" }, native: {},
      new: { capabilities: { output: { text: false } }, serviceTiers: ["priority", { id: " ultrafast " }, { id: "priority" }, 1, {}],
        rate: "x0.03", rateWas: "0.5×", variants: { high: {} }, decides: true, searches: true,
        api: { url: "https://fixture-private@local.invalid/" }, headers: { authorization: "fixture-private" } } };
  } } };
  ctx.plugins.push({ spec: "selected", hooks: hook });
  const [provider] = await providers(ctx, new AbortController().signal);
  expect(ignored).toBe(0);
  expect(provider?.models.map(m => m.id)).toEqual(["alias", "new"]);
  expect(provider?.models[0]).toMatchObject({ apiId: "native", name: "Alias", npm: "compatible", input: 56,
    output: 16, context: 64, image: true, inputs: ["text", "image"], outputs: ["audio"], temperature: false,
    cost: { input: 3, cache: { read: 0.25 } } });
  expect(provider?.models[1]).toMatchObject({ apiId: "new", image: null, inputs: null, outputs: [], temperature: null,
    rate: 0.03, rateWas: 0.5, variants: ["high"], decides: true, searches: true, serviceTiers: ["priority", "ultrafast"] });
  expect(JSON.stringify(provider)).not.toContain("fixture-private");
});

test("provider declarations prefer the hook and keep package defaults private", async () => {
  await using box = new Sandbox();
  writeFileSync(resolve(box.dir, "package.json"), JSON.stringify({ magpie: {
    maxConcurrency: 4, maxAccounts: 5, icon: "https://icons.invalid/id", token: "fixture-private",
  } }));
  box.plugin("declarations", `export default () => ({
    config(c) { c.provider.demo = { api: 'https://demo.invalid/?key=fixture-private' }; },
    auth: { provider: 'demo', single: true, maxConcurrency: 2400, maxAccounts: 1.5,
      icon: 'https://fixture-private@demo.invalid/a' },
  })`);
  const h = await box.host();
  h.send({ v: "1", id: 2, method: "providers" });
  expect((await h.until("providers")).providers[0]).toMatchObject({
    id: "demo", single: true, api: "", icon: "https://icons.invalid/id", maxConcurrency: 1000, maxAccounts: 5,
  });
  h.send({ v: "1", id: 3, method: "shutdown" });
  await h.stopped();
});

test("empty, fallback and cancellation remain distinct", async () => {
  const ctx = context();
  const controller = new AbortController();
  const hook = { id: "demo", models: async (): Promise<unknown> => ({}) };
  ctx.plugins.push({ spec: "selected", hooks: { provider: hook } });
  const read = () => list(ctx, "demo", metadata, undefined, controller.signal);
  const empty = await read();
  expect(project(empty.info)).toEqual([]);
  expect(empty.fellBack).toBe(false);
  hook.models = async () => ({ [Symbol.for("magpie.fellBack")]: true });
  expect((await read()).fellBack).toBe(true);
  hook.models = async () => { throw new Error("fixture-private"); };
  const fallback = await read();
  expect(fallback.fellBack).toBe(true);
  expect(project(fallback.info).map(m => m.id)).toEqual(["alias"]);
  const late = Promise.withResolvers<unknown>();
  hook.models = () => late.promise;
  const pending = read();
  controller.abort();
  const cancelled = await pending;
  late.resolve({ stale: {} });
  expect(cancelled.fellBack).toBe(true);
  expect(project(cancelled.info).map(m => m.id)).toEqual(["alias"]);
  expect(configured(ctx, "demo", metadata).info.models.stale).toBeUndefined();
});

test("switch projection and values share the same sixteen winning keys", () => {
  const ctx = context();
  const options = [{ key: "bad!", label: "Bad" }, { key: "show", label: " " },
    { key: "show", label: " Visible ", default: true, filtersModels: true, labels: { zh: " 显示 ", de: "" } },
    { key: "show", label: "Duplicate" }, ...Array.from({ length: 18 }, (_, n) => ({ key: String(n), label: "Other" }))];
  const rows = switches(options);
  ctx.owners.get("demo")!.hooks.auth!.options = options;
  expect(rows).toHaveLength(16);
  expect(rows[0]).toMatchObject({ label: "Visible", labels: { zh: "显示" }, filtersModels: true, default: true });
  expect(ctx.values("demo").show).toBe(true);
  ctx.switches.demo = { show: false };
  expect(ctx.values("demo").show).toBe(false);
  expect(Object.keys(ctx.values("demo")).sort()).toEqual(rows.map(r => r.key).sort());
  expect(methods([{ type: "api", keyless: true }, { type: "api", keyless: true, authorize() {} }]).map(m => m.keyless)).toEqual([false, true]);
});

test("quota facts preserve absent usage, zero balance, overage, dates and reset scope", () => {
  const r = reading({ balance: "$9", plan: "test", until: 1700000000, error: "fixture-private", signIn: "kept",
    resets: { count: 2, team: true, each: [{ window: "weekly", until: 1700000000000 }] },
    windows: [{ balance: 0 }, { used: 0 }, { used: 130, notModels: [1,"b"] }, { display: "unknown" }, { amount: 2, limit: 7 }] });
  expect(r.windows.map(w => w.used)).toEqual([null,0,130,null,null]);
  expect(r.windows.map(w => w.balance)).toEqual([0,null,null,null,null]);
  expect(r.windows[2]?.notModels).toEqual(["b"]);
  expect(r.balance).toBe("$9");
  expect(r.resets?.each[0]?.until).toBe(r.until);
  expect(r.until).toBe("2023-11-14T22:13:20.000Z");
  expect(JSON.stringify(r)).not.toContain("fixture-private");
  expect(reward({ outcome: "unknown", credit: 9 }).outcome).toBe("failed");
  expect(reward({ outcome: "claimed", credit: 9, streak: 1.7, until: 1000 })).toMatchObject({ outcome: "claimed", credit: 9, streak: 2, until: "1970-01-01T00:00:01.000Z" });
});
