import { expect, test } from "bun:test";
import { Sandbox } from "./hosts.ts";
import type { Target } from "../../plugin-host/src/wire.ts";

const id = "local-demo";
test("real host lists, reads, checks in and fetches the selected account with independent model IDs", async () => {
  await using s = new Sandbox();
  s.plugin("local-provider");
  s.save({ [id]: { type: "api", key: "fixture-a" }, [id + "#b"]: { type: "api", key: "fixture-b" } });
  const h = await s.host();
  h.send({ v: "1", id: 2, method: "providers" });
  const row = (await h.until("providers")).providers[0]!;
  expect(row.models.map(m => m.apiId)).toEqual(["native-a", "native-b"]);
  expect(row.accounts.map(a => a.models)).toEqual([["demo-a"], ["demo-b"]]);
  let call = 3;
  for (const [i, account] of row.accounts.entries()) {
    const params: Target = { provider: id, account: account.key, binding: account.binding, proxy: "direct" };
    const letter = i === 0 ? "a" : "b";
    h.send({ v: "1", id: call++, method: "usage", params });
    const { reading } = await h.until("usage");
    expect(reading.plan).toBe(`demo-${letter}`);
    expect(reading.windows.map(w => w.used)).toEqual([null, 0, null]);
    expect(reading.windows[0]?.balance).toBe(i === 0 ? 0 : 9);
    h.send({ v: "1", id: call++, method: "checkin", params });
    expect((await h.until("checkin")).reward.outcome).toBe(i === 0 ? "done" : "claimed");
    const req = call++;
    h.send({ v: "1", id: req, method: "fetch", window: 524288, params: { ...params, method: "POST", model: `demo-${letter}`,
      path: "/chat/completions", session: "fixture", headers: {} }, body: Buffer.from(JSON.stringify({model: `native-${letter}`})).toString("base64") });
    await h.until("end");
    const body = h.seen.flatMap(f => f.type === "chunk" && f.id === req ? [Buffer.from(f.data, "base64").toString()] : []).join("");
    expect(body).toContain(`"content":"${letter}"`);
    expect(body).toContain('"magpie_deferred":{"prompt_tokens":3,"completion_tokens":1}');
    h.send({ v: "1", id: call++, method: "usage", params: { ...params, binding: "stale" } });
    expect((await h.until("error")).code).toBe("account_changed");
  }
  h.send({ v: "1", id: call, method: "shutdown" });
  await h.stopped();
  expect(JSON.stringify(h.seen)).not.toMatch(/fixture-[ab]/);
}, 12000);
