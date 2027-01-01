import { afterAll, beforeAll, expect, spyOn, test } from "bun:test";
import { readFileSync } from "node:fs";
import { Refusal } from "../../plugin-host/src/auth-commit.ts";
import { createLegacyCheckin } from "../../plugin-host/src/legacy-checkin.ts";
import type { CheckinInit } from "../../plugin-host/src/legacy-checkin-http.ts";

const raw = readFileSync(new URL("../../configs/legacy-checkin-targets.json", import.meta.url), "utf8");
const actions = createLegacyCheckin(JSON.parse(raw));
const now = Date.parse("2026-10-07T03:00:00.000Z");
const secret = "synthetic-secret-never-publish";
const json = (value: unknown, status = 200) => Response.json(value, { status, headers: { "x-private": secret } });

let restoreFetch: (() => void) | undefined;
beforeAll(() => {
  const spy = spyOn(globalThis, "fetch").mockImplementation(Object.assign(async () => { throw new Error("unexpected global fetch"); }, { preconnect: fetch.preconnect }));
  restoreFetch = () => spy.mockRestore();
});
afterAll(() => restoreFetch?.());

type ReplyStep = () => Response | Promise<Response>;
function fixture(site: string, steps: ReplyStep[], controller = new AbortController(), clock = now) {
  const requests: { url: string; init: CheckinInit }[] = [];
  const run = () => actions.run({ site, now: clock, signal: controller.signal, fetch: async (url, init) => {
    requests.push({ url, init });
    const step = steps[requests.length - 1];
    if (!step) throw new Error("unexpected vendor call");
    return step();
  } });
  const asked = () => requests.map(({ url, init }) => {
    expect(actions.allows(site, url, init, controller.signal)).toBe(true);
    expect(init.signal).toBe(controller.signal);
    expect(init.redirect).toBe("manual");
    expect(init.credentials).toBe("omit");
    expect(init.body).toBe(init.method === "POST" ? "{}" : undefined);
    expect(init.headers.has("authorization")).toBe(false);
    expect(init.headers.has("cookie")).toBe(false);
    return `${init.method} ${url}`;
  });
  return { requests, run, asked };
}

const wb = "https://copilot.tencent.com";
const wbStatus = `POST ${wb}/v2/billing/meter/checkin-activity-status`;
const wbClaim = `POST ${wb}/v2/billing/meter/daily-checkin`;
const wbProbe = `POST ${wb}/billing/meter/get-user-resource-summary`;
const wbOpen = () => json({ code: 0, data: { active: true, today_checked_in: false, streak_days: "2" } });
const unauthorized = () => new Response(secret, { status: 401 });
const quota = () => json({ code: 0, data: { Packages: [] } });

test("WorkBuddy checks status before claiming and accepts string credits", async () => {
  const f = fixture("workbuddy", [wbOpen, () => json({ code: 0, data: { credit: "50.5", streak_days: 3, message: secret } })]);
  expect(await f.run()).toEqual({ outcome: "claimed", credit: 50.5, streak: 3 });
  expect(f.asked()).toEqual([wbStatus, wbClaim]);
  expect(f.requests[0]?.init.headers.get("user-agent")).toBe("WorkBuddy/5.5.6");
  const race = fixture("workbuddy", [wbOpen, () => json({ code: "1001", msg: secret })]);
  expect(await race.run()).toEqual({ outcome: "done", streak: 2 });
  expect(race.asked()).toEqual([wbStatus, wbClaim]);
});

test("WorkBuddy probes same fetch on either 401, and never publishes the vendor message", async () => {
  const status = fixture("workbuddy", [unauthorized, quota]);
  expect(await status.run()).toEqual({ outcome: "own-app" });
  expect(status.asked()).toEqual([wbStatus, wbProbe]);
  const claim = fixture("workbuddy", [wbOpen, () => json({ code: 401, msg: secret }), quota]);
  expect(await claim.run()).toEqual({ outcome: "own-app" });
  expect(claim.asked()).toEqual([wbStatus, wbClaim, wbProbe]);
  const dead = fixture("workbuddy", [unauthorized, unauthorized]);
  expect(await dead.run()).toEqual({ outcome: "failed", reason: "sign_in_expired" });
  expect(dead.asked()).toEqual([wbStatus, wbProbe]);
  for (const [code, outcome] of [[1002, "ineligible"], [1003, "inactive"]] as const) {
    const f = fixture("workbuddy", [() => json({ code, msg: secret }, 400)]);
    expect(await f.run()).toEqual({ outcome });
    expect(f.asked()).toEqual([wbStatus]);
  }
});

const trae = "https://api.trae.cn/trae/api/v2/ug/checkin_credits";
const traeOpen = () => json({ code: 0, enable: true, checked_in: false, credits: 100 });

test("Trae distinguishes status and claim 9074 and carries forward the base credit", async () => {
  const refusal = () => json({ code: 9074, message: secret }, 429);
  const a = fixture("trae-cn", [refusal]);
  expect(await a.run()).toEqual({ outcome: "failed", reason: "try_later" });
  expect(a.asked()).toEqual([`POST ${trae}/status`]);
  const b = fixture("trae-cn", [traeOpen, refusal]);
  expect(await b.run()).toEqual({ outcome: "own-app" });
  expect(b.asked()).toEqual([`POST ${trae}/status`, `POST ${trae}/claim`]);
  const c = fixture("trae-cn", [traeOpen, () => json({ code: 0, extra_credits: 25 })]);
  expect(await c.run()).toEqual({ outcome: "claimed", credit: 125 });
  expect(c.asked()).toEqual(b.asked());
  for (const [code, outcome] of [[9095, { outcome: "ineligible" }],
    [1001, { outcome: "failed", reason: "sign_in_expired" }]] as const) {
    const f = fixture("trae-cn", [() => json({ code, message: secret })]);
    expect(await f.run()).toEqual(outcome);
    expect(f.asked()).toEqual([`POST ${trae}/status`]);
  }
});

test("both MiniMax sites require the selected loader's fetch", async () => {
  for (const site of ["minimax-code", "minimax-code-global"]) {
    expect(await actions.run({ site, now, signal: new AbortController().signal }))
      .toEqual({ outcome: "failed", reason: "unsupported" });
    const f = fixture(site, [() => json({ data: { days: [] } })]);
    expect(await f.run()).toEqual({ outcome: "inactive" });
    expect(f.asked()).toHaveLength(1);
  }
});

const qoderRoot = (host: string) => `https://${host}/sash/api/v1/me/campaigns`;
function campaign(campaignId: string, claimStatus = "CLAIMABLE", times: { startAt?: number; endAt?: number } = {}) {
  return { campaignId, claimStatus, actionType: "CLAIM_BENEFIT", benefit: { amount: 100 }, ...times };
}
const qClaim = () => json({ data: { status: "CLAIMED", benefit: { amount: 0 } } });

for (const [site, host] of [["qoder", "openapi.qoder.sh"], ["qoder-cn", "openapi.qoder.com.cn"]] as const) {
  test(`${site} claims only daily campaigns; window does not gate a CLAIMABLE item`, async () => {
    const end = now + 45_000;
    const base = qoderRoot(host);
    const f = fixture(site, [() => json({ campaigns: [
      { ...campaign("ignored"), actionType: "INVITE" }, campaign("no-window"),
      campaign("future", "CLAIMABLE", { startAt: now + 1000, endAt: now + 2000 }),
      campaign("active", "CLAIMED", { startAt: (now - 1000) / 1000, endAt: end / 1000 }),
    ] }), qClaim, () => json({ status: "CLAIMED", benefit: { amount: 50 } })]);
    expect(await f.run()).toEqual({ outcome: "claimed", credit: 150, until: new Date(end).toISOString() });
    expect(f.asked()).toEqual([`GET ${base}`, `POST ${base}/no-window/claim`, `POST ${base}/future/claim`]);
  });
}

test("Qoder active window is [start,end), and partial failure wins without exposing raw bytes", async () => {
  const base = qoderRoot("openapi.qoder.sh");
  const panel = () => json({ campaigns: [campaign("first", "CLAIMED", { startAt: now, endAt: now + 1000 })] });
  expect(await fixture("qoder", [panel]).run()).toEqual({ outcome: "done", credit: 100, until: new Date(now + 1000).toISOString() });
  expect(await fixture("qoder", [panel], new AbortController(), now + 1000).run())
    .toEqual({ outcome: "failed", reason: "try_later" });
  const empty = fixture("qoder", [() => json({ campaigns: [] })]);
  expect(await empty.run()).toEqual({ outcome: "inactive" });
  const f = fixture("qoder", [() => json({ campaigns: [campaign("a"), campaign("b"), campaign("c")] }),
    qClaim, () => json({ data: { status: secret }, message: secret }), qClaim]);
  expect(await f.run()).toEqual({ outcome: "failed", reason: "vendor_refused" });
  expect(f.asked()).toEqual([`GET ${base}`, `POST ${base}/a/claim`, `POST ${base}/b/claim`, `POST ${base}/c/claim`]);
});

test("Qoder rejects path-like IDs and caps writes before the first claim", async () => {
  const base = qoderRoot("openapi.qoder.sh");
  for (const id of ["..", "a/b", "%2e%2e", "x?y", "x\ny"]) {
    const f = fixture("qoder", [() => json({ campaigns: [campaign(id)] })]);
    expect(await f.run()).toEqual({ outcome: "failed", reason: "unsafe_campaign_id" });
    expect(f.asked()).toEqual([`GET ${base}`]);
  }
  const f = fixture("qoder", [() => json({ campaigns: Array.from({ length: 33 }, (_, i) => campaign(`id-${i}`)) })]);
  expect(await f.run()).toEqual({ outcome: "failed", reason: "campaign_limit" });
  expect(f.asked()).toEqual([`GET ${base}`]);
});

test("request guard rejects alternate hosts, query, paths, credentials and follow mode", async () => {
  const f = fixture("trae-cn", [() => json({ code: 0, enable: false })]);
  expect(await f.run()).toEqual({ outcome: "inactive" });
  const req = f.requests[0]!;
  const { signal } = req.init;
  for (const url of [req.url + "?x=1", req.url + "/", req.url.replace("api.trae.cn", "api.trae.cn.invalid"),
    req.url.replace("https://", "https://user@"), req.url.replace("https://", "http://")]) {
    expect(actions.allows("trae-cn", url, req.init, signal)).toBe(false);
  }
  const h = new Headers(req.init.headers);
  h.set("authorization", secret);
  expect(actions.allows("trae-cn", req.url, { ...req.init, headers: h }, signal)).toBe(false);
  expect(actions.allows("trae-cn", req.url, req.init, new AbortController().signal)).toBe(false);
  expect(actions.allows("trae-cn", req.url, { ...req.init, redirect: "follow" } as unknown as CheckinInit, signal)).toBe(false);
  expect(actions.allows("workbuddy-ai", req.url, req.init, signal)).toBe(false);
});

test("redirect, oversized reply, cancel and changed binding cannot lead to a claim", async () => {
  const redirect = fixture("trae-cn", [() => new Response(secret, { status: 307, headers: { location: `${trae}/claim` } })]);
  expect(await redirect.run()).toEqual({ outcome: "failed", reason: "redirect" });
  expect(redirect.asked()).toEqual([`POST ${trae}/status`]);
  const big = fixture("trae-cn", [() => new Response(new ReadableStream<Uint8Array>({ start(stream) {
    stream.enqueue(new Uint8Array(700_000));
    stream.enqueue(new Uint8Array(700_000));
    stream.close();
  } }))]);
  expect(await big.run()).toEqual({ outcome: "failed", reason: "response_too_large" });
  expect(big.asked()).toEqual([`POST ${trae}/status`]);
  const controller = new AbortController();
  const cancel = fixture("trae-cn", [() => { controller.abort(new Error(secret)); return traeOpen(); }], controller);
  await expect(cancel.run()).rejects.toThrow("cancelled");
  expect(cancel.requests).toHaveLength(1);
  const changed = fixture("trae-cn", [() => { throw new Refusal("account_changed"); }]);
  await expect(changed.run()).rejects.toThrow("account_changed");
  expect(changed.requests).toHaveLength(1);
  const offline = fixture("workbuddy", [() => { throw new Error(`ECONNRESET ${secret}`); }]);
  expect(await offline.run()).toEqual({ outcome: "failed", reason: "transport", offline: true });
  expect(offline.asked()).toEqual([wbStatus]);
});
