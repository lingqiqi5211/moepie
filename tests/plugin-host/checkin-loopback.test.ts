import { expect, test } from "bun:test";
import { copyFileSync, cpSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { Sandbox } from "./hosts.ts";

// Lay out the same files as the embedded host. Replace the transport below
// routedFetch, before loading main.ts. Only the loopback peer is reachable.
function entry(dir: string, port: number) {
  const bundle = resolve(dir, "host");
  cpSync(resolve(import.meta.dir, "../../plugin-host/src"), bundle, { recursive: true });
  copyFileSync(resolve(import.meta.dir, "../../configs/legacy-checkin-targets.json"), resolve(bundle, "legacy-checkin-targets.json"));
  const path = resolve(dir, "start.ts");
  writeFileSync(path, `
    const real = globalThis.fetch;
    globalThis.fetch = async (url, init) => {
      const headers = new Headers(init.headers);
      headers.set("x-test-target", String(url));
      const reply = await real("http://127.0.0.1:${port}/", { ...init, headers, redirect: "manual", proxy: "" });
      return new Response(reply.body, {status: reply.status});
    };
    await import("./host/main.ts");
  `);
  return path;
}

test("legacy check-in reports only the binding confirmed by the selected OAuth refresh", async () => {
  let calls = 0;
  using server = Bun.serve({ hostname: "127.0.0.1", port: 0, fetch() {
    return Response.json(++calls === 1 ? {code:0, data:{active:true, today_checked_in:false}}
      : {code:0, data:{credit:9}});
  } });
  await using sandbox = new Sandbox();
  const owner = "@magpie-community/opencode-workbuddy-auth";
  const target = resolve(sandbox.dir, "oauth.ts");
  writeFileSync(target, `export default () => ({auth:{
    provider:'workbuddy', methods:[{type:'oauth'}],
    refresh(){return {access:'fixture-private-new', expires:Date.now()+86400000};},
    async loader(get){
      if ((await get()).access !== 'fixture-private-new') throw new Error('expected refresh');
      return {fetch:(url, init) => fetch(url, init)};
    }
  }})`);
  sandbox.register(owner + "@1.0.0", target);
  sandbox.save({workbuddy:{type:"oauth", uid:"fixture-private-user", access:"fixture-private-old",
    refresh:"fixture-private-renew", expires:1, __moepiePackage:owner}});
  const host = sandbox.start(9000, false, entry(sandbox.dir, server.port!));
  expect((await host.until("initialized")).plugins[0]!.ok).toBe(true);
  host.send({v:"1", id:2, method:"providers", inventory:true});
  const seat = (await host.until("providers")).providers[0]!.accounts[0]!;
  const params = {provider:"workbuddy", account:seat.key, binding:seat.binding, proxy:"direct"};
  host.send({v:"1", id:3, method:"legacyCheckin", params, tag:seat.checkinBinding!.tag});
  const changed = await host.until("auth");
  expect(changed.binding).not.toBe(seat.binding);
  expect((await host.until("legacyCheckin")).reward).toEqual({outcome:"claimed", credit:9, streak:0,
    until:"", failure:null, rotatedBinding:changed.binding});
  expect(calls).toBe(2);
  host.send({v:"1", id:4, method:"shutdown"});
  await host.stopped();
});

const cases = [
  ["workbuddy", "workbuddy", "https://copilot.tencent.com/v2/billing/meter/checkin-activity-status",
    "https://copilot.tencent.com/v2/billing/meter/daily-checkin"],
  ["trae-cn", "trae", "https://api.trae.cn/trae/api/v2/ug/checkin_credits/status",
    "https://api.trae.cn/trae/api/v2/ug/checkin_credits/claim"],
  ["qoder", "qoder", "https://openapi.qoder.sh/sash/api/v1/me/campaigns",
    "https://openapi.qoder.sh/sash/api/v1/me/campaigns/example/claim"],
  ["qoder-cn", "qoder", "https://openapi.qoder.com.cn/sash/api/v1/me/campaigns",
    "https://openapi.qoder.com.cn/sash/api/v1/me/campaigns/example/claim"],
] as const;

for (const [provider, pkg, status, claim] of cases) {
  test(`${provider} private check-in binds both operations to one loader and rejects other destinations`, async () => {
    const calls: (string | null)[][] = [];
    using server = Bun.serve({ hostname: "127.0.0.1", port: 0, async fetch(req) {
      calls.push([req.method, req.headers.get("x-test-target"), req.headers.get("authorization"), await req.text()]);
      const value = calls.length === 1
        ? { data: { active: true, today_checked_in: false }, code: 0, enable: true, checked_in: false,
          campaigns: [{ campaignId: "example", claimStatus: "CLAIMABLE", actionType: "CLAIM_BENEFIT" }] }
        : { code: 0, credits: 17, data: { credit: 17, status: "CLAIMED", benefit: { amount: 17 } } };
      return Response.json({ ...value, message: "fixture-private-response" });
    } });
    await using sandbox = new Sandbox();
    const owner = `@magpie-community/opencode-${pkg}-auth`;
    const target = resolve(sandbox.dir, "loader.ts");
    writeFileSync(target, `export default () => ({auth:{
      provider: ${JSON.stringify(provider)},
      async loader(get) {
        const saved = await get();
        // Attempts outside the operation or a second send in it must stop
        // before the loopback transport. The server counts every delivery.
        await fetch(${JSON.stringify(status)}).catch(() => {});
        return {fetch: async (url, init) => {
          const headers = new Headers(init.headers);
          headers.set("authorization", saved.key);
          if (saved.uid === "attack") return fetch(url + "?unapproved", { ...init, headers });
          const reply = await fetch(url, { ...init, headers });
          await fetch(url, { ...init, headers }).catch(() => {});
          return reply;
        }};
      }
    }})`);
    sandbox.register(owner + "@1.0.0", target);
    sandbox.save({
      [provider]: { type: "api", key: "fixture-private-a", uid: "attack", __moepiePackage: owner },
      [`${provider}#b`]: { type: "api", key: "fixture-private-b", uid: "synthetic-identity-b", __moepiePackage: owner },
    });
    const host = sandbox.start(9000, false, entry(sandbox.dir, server.port!));
    expect((await host.until("initialized")).plugins[0]!.ok).toBe(true);
    host.send({ v: "1", id: 2, method: "providers", inventory: true });
    const seats = (await host.until("providers")).providers[0]!.accounts;
    const send = (id: number, index: number, expected = index) => {
      const seat = seats[index]!;
      const params = { provider, account: seat.key, binding: seat.binding, proxy: "direct" };
      const hint = seats[expected]!.checkinBinding!;
      expect(hint).toMatchObject({ kind: "legacy", runnable: true });
      host.send({ v: "1", id, method: "legacyCheckin", params, tag: hint.tag });
    };
    send(3, 1, 0);
    expect(await host.until("error", "legacyCheckin")).toMatchObject({ type: "error", id: 3, code: "account_changed" });
    send(4, 0);
    expect(await host.until("error", "legacyCheckin")).toMatchObject({ type: "error", id: 4 });
    expect(calls).toEqual([]);
    send(5, 1);
    expect((await host.until("legacyCheckin")).reward).toEqual({ outcome: "claimed", credit: 17, streak: 0, until: "", failure: null });
    expect(calls).toEqual([
      [pkg === "qoder" ? "GET" : "POST", status, "fixture-private-b", pkg === "qoder" ? "" : "{}"],
      ["POST", claim, "fixture-private-b", "{}"],
    ]);
    host.send({ v: "1", id: 6, method: "shutdown" });
    await host.stopped();
    expect(JSON.stringify(host.seen)).not.toContain("synthetic-identity");
  });
}
