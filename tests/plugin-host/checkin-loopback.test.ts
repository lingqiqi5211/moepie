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
      const target = new URL("http://127.0.0.1:${port}/");
      if (target.hostname !== "127.0.0.1") throw new Error("non-loopback destination");
      const reply = await real(target, { ...init, headers, redirect: "manual", proxy: "" });
      return new Response(reply.body, {status: reply.status, headers: reply.headers});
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

test("MiniMax keeps refusals, credentials and signatures out of replies, events and logs", async () => {
  const marker = "Bearer synthetic-status-token";
  let calls = 0, signature = "";
  using server = Bun.serve({ hostname: "127.0.0.1", port: 0, fetch(req) {
    calls++;
    signature = req.headers.get("x-signature") ?? "";
    return Response.json({base_resp:{status_code: 123, status_msg: marker}, data:{claim_result:1}}, { status: 500 });
  } });
  await using box = new Sandbox();
  const owner = "@magpie-community/opencode-minimax-auth";
  const target = resolve(box.dir, "loader.ts");
  writeFileSync(target, `export default () => ({auth:{
    provider:'minimax-code',
    async loader(get) {
      const saved = await get();
      if (saved.uid === 'no-fetch') return {};
      return {fetch: async (url, init) => {
        const headers = new Headers(init.headers);
        headers.set('authorization', saved.key);
        if (saved.uid === 'changed') headers.delete('x-signature');
        if (saved.uid === 'clock') headers.set('x-timestamp', '0');
        return fetch(url, {...init, headers});
      }};
    }
  }})`);
  box.register(owner, target);
  const provider = "minimax-code";
  box.save(Object.fromEntries(["ok", "no-fetch", "changed", "clock"].map(uid =>
    [`${provider}#${uid}`, {type:"api", uid, key:"fixture-private-key", __moepiePackage:owner}])));
  const host = box.start(9000, false, entry(box.dir, server.port!));
  expect((await host.until("initialized")).plugins[0]!.ok).toBe(true);
  host.send({v:"1", id:2, method:"providers", inventory:true});
  const seats = (await host.until("providers")).providers[0]!.accounts;
  const send = (id: number, uid: string) => {
    const seat = seats.find(s => s.key === `${provider}#${uid}`)!;
    const params = {provider, account:seat.key, binding:seat.binding, proxy:"direct"};
    host.send({v:"1", id, method:"legacyCheckin", params, tag:seat.checkinBinding!.tag});
  };
  send(3, "no-fetch");
  expect(await host.until("error", "legacyCheckin")).toMatchObject({ type:"error", code:"unsupported" });
  send(4, "changed");
  expect(await host.until("error", "legacyCheckin")).toMatchObject({ type:"error", code:"refused" });
  send(5, "clock");
  expect(await host.until("error", "legacyCheckin")).toMatchObject({ type:"error", id:5, code:"refused" });
  expect(calls).toBe(0);
  send(6, "ok");
  expect((await host.until("legacyCheckin")).reward).toEqual({outcome:"failed", credit:0, streak:0, until:"", failure:null});
  expect(calls).toBe(1);
  host.send({v:"1", id:7, method:"shutdown"});
  await host.stopped();
  const observed = JSON.stringify(host.seen) + await host.stderr();
  expect(signature.length).toBe(32);
  expect(observed.includes(signature)).toBe(false);
  expect(observed).not.toContain(marker);
});

const mini = (host: string, op: string) => `https://${host}/minimax-cloud/api/v1/signin/${op}?timezone_id=Asia%2FShanghai`;
const cases = [
  ["minimax-code", "minimax", mini("agent.minimax.cn", "status"), mini("agent.minimax.cn", "claim")],
  ["minimax-code-global", "minimax", mini("agent.minimax.io", "status"), mini("agent.minimax.io", "claim")],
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
    const signed: string[] = [];
    const destinations: string[] = [];
    using server = Bun.serve({ hostname: "127.0.0.1", port: 0, async fetch(req) {
      destinations.push(new URL(req.url).hostname);
      if (pkg === "minimax") signed.push(req.headers.get("x-signature") ?? "");
      calls.push([req.method, req.headers.get("x-test-target"), req.headers.get("authorization"), await req.text()]);
      const value = calls.length === 1
        ? { data: { active: true, today_checked_in: false, days: [{ is_today: true, status: 2 }] }, code: 0, enable: true, checked_in: false,
          campaigns: [{ campaignId: "example", claimStatus: "CLAIMABLE", actionType: "CLAIM_BENEFIT" }] }
        : { code: 0, credits: 17, data: { credit: 17, status: "CLAIMED", benefit: { amount: 17 }, claim_result: 1, points: 17 } };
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
    const get = pkg === "qoder" || pkg === "minimax";
    expect(calls).toEqual([
      [get ? "GET" : "POST", status, "fixture-private-b", get ? "" : "{}"],
      ["POST", claim, "fixture-private-b", "{}"],
    ]);
    host.send({ v: "1", id: 6, method: "shutdown" });
    await host.stopped();
    expect(destinations).toEqual(["127.0.0.1", "127.0.0.1"]);
    const observed = JSON.stringify(host.seen) + await host.stderr();
    expect(observed).not.toContain("synthetic-identity");
    if (pkg === "minimax") {
      expect(signed).toHaveLength(2);
      for (const value of signed) {
        expect(/^[0-9a-f]{32}$/.test(value)).toBe(true);
        expect(observed.includes(value)).toBe(false);
      }
    }
  });
}
