import { expect, test } from "bun:test";
import { existsSync } from "node:fs";
import { asking, ui } from "../../plugin-host/src/pi-ui.ts";
import type { Form, LoginRequest } from "../../plugin-host/src/wire.ts";
import { Sandbox } from "./hosts.ts";
import { localPi } from "./local-pi.ts";

type Host = Awaited<ReturnType<Sandbox["host"]>>;
function sender(host: Host) {
  let id = 1;
  return (message: LoginRequest | { method: "retireLogins" | "shutdown" }) => host.send({ ...message, v: "1", id: ++id });
}
function form(host: Host, now = Date.now()): Form {
  return { provider: "localpi", account: "", binding: "", index: 0, inputs: {}, proxy: "direct",
    attempt: `pi-${host.pid}-${now}-${crypto.randomUUID().replaceAll("-", "")}` };
}

test("Pi login isolates simultaneous attempts, pins the callback and keeps the first expiry through commit", async () => {
  await using box = new Sandbox();
  localPi(box);
  const host = await box.host(), send = sender(host);
  const now = Date.now() - 60_000;
  const blue = form(host, now), yellow = form(host);
  for (const params of [blue, yellow]) {
    send({ method: "prompt", params });
    const q = (await host.until("prompt")).question!;
    expect(q.options).toEqual([{ label: "China", value: "cn", hint: "Region A" }]);
    params.inputs[q.key] = "cn";
  }
  for (const params of [yellow, blue]) {
    send({ method: "prompt", params });
    const q = (await host.until("prompt")).question!;
    expect(q).toMatchObject({ type: "text", message: "Team", placeholder: "blue" });
    params.inputs[q.key] = params === blue ? "blue" : "yellow";
    send({ method: "prompt", params });
    expect((await host.until("prompt")).question).toBeNull();
  }
  for (const params of [blue, yellow]) {
    send({ method: "authorize", params });
    const page = await host.until("challenge");
    expect(page.handle).toBe(params.attempt!);
    expect(page.instructions).toBe(params === blue ? "Choose blue" : "Choose yellow");
    expect(page.paste).toBe(true);
    if (params === blue) expect(page.expires).toBe(now + 600_000);
  }
  send({ method: "cancelLogin", handle: yellow.attempt! }); await host.until("ack");
  send({ method: "authorize", params: blue });
  expect((await host.until("error")).code).toBe("invalid_state");
  send({ method: "callback", handle: blue.attempt!, reply: { callbackUrl: "https://app.invalid/done?state=ok&code=good" } });
  const ready = await host.until("prepared");
  expect(existsSync(box.file)).toBe(false);
  send({ method: "commitLogin", handle: ready.handle }); await host.until("saved");
  expect(box.read().localpi).toMatchObject({ type: "oauth", accountId: "blue", region: "cn", access: "fixture-private-blue" });
  for (const attempt of [blue.attempt, yellow.attempt]) {
    send({ method: "prompt", params: { ...form(host), attempt } });
    expect((await host.until("error")).code).toBe("invalid_state");
  }
  send({ method: "shutdown" }); await host.stopped();
});

test("Pi attempts require the current host, an unexpired handle, identical target and exact ordered answers", async () => {
  await using box = new Sandbox();
  localPi(box);
  const host = await box.host(), other = await box.host(), send = sender(host);
  for (const params of [form(other), { ...form(host), attempt: undefined }, form(host, Date.now() - 600_001)]) {
    send({ method: "prompt", params });
    expect((await host.until("error")).code).toBe("invalid_state");
  }
  const params = form(host);
  send({ method: "prompt", params }); await host.until("prompt");
  for (const patch of [{ proxy: "" }, { account: "localpi#two", binding: "unknown" }, { provider: "native" }]) {
    send({ method: "prompt", params: { ...params, ...patch } });
    expect((await host.until("error")).code).toBe("invalid_state");
  }
  send({ method: "prompt", params });
  expect((await host.until("error")).code).toBe("invalid_state");
  const open = form(host);
  send({ method: "prompt", params: open }); await host.until("prompt");
  send({ method: "retireLogins" });
  send({ method: "prompt", params: { ...open, inputs: { pi0: "cn" } } });
  expect((await host.until("error")).code).toBe("invalid_state");
  expect(existsSync(box.file)).toBe(false);
  send({ method: "shutdown" }); await host.stopped();
});

test("Pi custom UI uses visible IDs, awaits a waiting screen and disposes on completion, refusal and cancellation", async () => {
  const controller = new AbortController();
  let disposed = 0, input = 0;
  const dispose = () => { disposed++; };
  const show = (factory: Parameters<ReturnType<typeof ui>["custom"]>[0]) => asking.run({ signal: controller.signal, notify() {},
    prompt: async q => { expect(q.message).toBe("Choose"); return "org"; } }, () => ui({}).custom(factory));
  expect(await show((_, _theme, _keys, done) => ({ dispose, children: [{ text: "Choose" },
    { items: [{ label: "Organization", value: "org" }], onSelect: done }] }))).toEqual({ label: "Organization", value: "org" });
  expect(await show((_, _theme, _keys, done) => {
    setTimeout(() => (done as (x: string) => void)("ready"), 10);
    return { dispose, render: () => ["Waiting"] };
  })).toBe("ready");
  await expect(show(() => ({ dispose, render: () => ["First", "Second"], handleInput() { input++; } }))).rejects.toThrow("unsupported");
  const waiting = show(() => ({ dispose, render: () => [] }));
  controller.abort();
  await expect(waiting).rejects.toThrow();
  expect(input).toBe(0);
  expect(disposed).toBe(4);
});
