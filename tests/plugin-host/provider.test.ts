import { expect, test } from "bun:test";
import localProvider from "./local-provider.ts";

const a = async () => ({ type: "api" as const, key: "fixture-a" });
const b = async () => ({ type: "api" as const, key: "fixture-b" });

// Exercise the hooks directly until the shared host has provider RPCs.
test("local provider keeps model IDs, switches and wallet readings distinct", async () => {
  let show = true;
  const { auth, provider } = await localProvider({ magpie: { option: (id, key) => id === "local-demo" && key === "show" && show } });
  const list = () => a().then(auth => provider.models({}, { auth }));
  const models = await list();
  expect(Object.keys(models)).toEqual(["demo-a"]);
  expect(models["demo-a"]?.api.id).toBe("native-a");
  expect(models["demo-a"]?.serviceTiers).toEqual(["priority", { id: "ultrafast" }]);
  expect(Object.keys(await provider.models({}, { auth: await b() }))).toEqual(["demo-b"]);
  show = false;
  expect(await list()).toEqual({});
  expect((await auth.usage(a)).windows).toEqual([
    { name: "wallet", balance: 0, unit: "credits" }, { name: "daily", used: 0 }, { name: "status", display: "unknown" },
  ]);
  expect((await auth.usage(b)).windows[0]?.balance).toBe(9);
  expect(await Promise.all([auth.checkin(a), auth.checkin(b)])).toEqual([{ outcome: "done" }, { outcome: "claimed" }]);
});

test("local fetch checks the selected account, respects abort and carries deferred usage", async () => {
  const { auth } = await localProvider({ magpie: { option: () => true } });
  const [one, two] = await Promise.all([auth.loader(a), auth.loader(b)]);
  const url = `${one.baseURL}/chat/completions`;
  const request = { method: "POST", body: JSON.stringify({ model: "native-a" }) };
  await expect(two.fetch(url, request)).rejects.toThrow("Unexpected fixture request");
  const signal = AbortSignal.abort(new Error("cancelled"));
  await expect(one.fetch(url, { ...request, signal })).rejects.toThrow("cancelled");
  const res = await one.fetch(url, request);
  expect(res.status).toBe(200);
  expect(res.headers.get("content-type")).toBe("text/event-stream");
  expect(await res.text()).toBe('data: {"choices":[{"index":0,"delta":{"content":"a"},"finish_reason":"stop"}],"usage":{"prompt_tokens":7,"completion_tokens":2,"magpie_deferred":{"prompt_tokens":3,"completion_tokens":1}}}\n\ndata: [DONE]\n\n');
});
