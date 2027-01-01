import { afterAll, beforeAll, expect, spyOn, test } from "bun:test";
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { createLegacyCheckin } from "../../plugin-host/src/legacy-checkin.ts";
import type { CheckinInit } from "../../plugin-host/src/legacy-checkin-http.ts";
import { valid } from "../../plugin-host/src/pipes.ts";

const bundled = readFileSync(new URL("../../configs/legacy-checkin-targets.json", import.meta.url), "utf8");
const actions = createLegacyCheckin(JSON.parse(bundled));
const sites = [["minimax-code", "agent.minimax.cn"], ["minimax-code-global", "agent.minimax.io"]] as const;
const privateText = "fixture-private-not-a-reason";
const now = 1_791_342_000_987;
let external = 0;
let restore: () => void;
beforeAll(() => {
  const blocked = Object.assign(async () => { external++; throw new Error("no network"); }, { preconnect: fetch.preconnect });
  const spy = spyOn(globalThis, "fetch").mockImplementation(blocked);
  restore = () => spy.mockRestore();
});
afterAll(() => { restore(); expect(external).toBe(0); });

const panel = (status = 2) => Response.json({ data: { days: [
  { day_no: 1, points: 13, status: 3, is_today: false },
  { day_no: 4, points: 800.5, bonus_points: 500, status, is_today: true },
] } });
const claim = (claim_result = 1, day_no = 5, points = 50) => Response.json({ base_resp: { status_code: 0 },
  data: { claim_result, day_no, points, claim_id: privateText } });
async function execute(steps: Response[], site = "minimax-code") {
  const requests: { url: string; init: CheckinInit }[] = [];
  const signal = new AbortController().signal;
  const clock = spyOn(Date, "now").mockImplementation(() => now + 3000 * requests.length);
  try {
    const result = await actions.run({ site, now, signal, async fetch(url, init) {
      const response = steps[requests.length];
      requests.push({ url, init });
      if (!response) throw new Error("unexpected request");
      return response;
    } });
    expect(requests.length).toBe(steps.length);
    expect(JSON.stringify(result)).not.toContain(privateText);
    return { result, requests, signal };
  } finally { clock.mockRestore(); }
}

// SHA-256 of the two reference header values at fixed clock instants. Do not
// duplicate the protocol constant or print a signature in assertion output.
const fingerprints = ["0c55cc343e553560ae85295242ebbd15321d896f238314357329c767be5c1c39",
  "7cc0963c4c21ccbd190d0350c3abc33dacd2e4f54cd920a7c8e70ff02720c7e3"];
for (const [site, host] of sites) {
  test(`${site} signs the fixed GET and POST independently using the exact body and current second`, async () => {
    const { result, requests, signal } = await execute([panel(), claim()], site);
    expect(result).toEqual({ outcome: "claimed", credit: 50, streak: 5 });
    for (const [i, { url, init }] of requests.entries()) {
      expect(url).toBe(`https://${host}/minimax-cloud/api/v1/signin/${i ? "claim" : "status"}?timezone_id=Asia%2FShanghai`);
      expect(init.method).toBe(i ? "POST" : "GET");
      expect(init.body).toBe(i ? "{}" : undefined);
      expect(init.signal).toBe(signal);
      expect(init.redirect).toBe("manual");
      expect(init.credentials).toBe("omit");
      expect([...init.headers.keys()].sort()).toEqual(["accept", "content-type", "x-signature", "x-timestamp"]);
      for (const key of ["accept", "content-type"]) expect(init.headers.get(key)).toBe("application/json");
      expect(init.headers.get("x-timestamp")).toBe(String(1791342000 + 3 * i));
      expect(createHash("sha256").update(init.headers.get("x-signature") ?? "").digest("hex")).toBe(fingerprints[i]!);
      expect(actions.allows(site, url, init, signal)).toBe(true);
      for (const key of ["x-signature", "x-timestamp", "authorization"]) {
        const headers = new Headers(init.headers);
        headers.set(key, key === "x-timestamp" ? "1791342042" : privateText);
        expect(actions.allows(site, url, { ...init, headers }, signal)).toBe(false);
      }
      expect(actions.allows(site, url.split("?")[0]!, init, signal)).toBe(false);
      expect(actions.allows(site, url, { ...init, body: i ? undefined : "{}" }, signal)).toBe(false);
      expect(actions.allows(site, url, { ...init, method: i ? "GET" : "POST" }, signal)).toBe(false);
    }
    expect(external).toBe(0);
  });

  test(`${site} accepts only a target and tag from the caller`, () => {
    const params = { provider: site, account: site, binding: "fake", proxy: "direct" };
    const frame = { v: "1", id: 3, method: "legacyCheckin", params, tag: "c".repeat(64) };
    expect(valid(frame)).toBe(true);
    for (const extra of [{ url: "https://example.invalid" }, { headers: {} }, { body: "{}" }, { method: "POST" }]) {
      expect(valid({ ...frame, ...extra })).toBe(false);
      expect(valid({ ...frame, params: { ...params, ...extra } })).toBe(false);
    }
  });
}

test("MiniMax configuration requires Shanghai time on both operations", () => {
  for (const [site] of sites) for (const fields of [["status"], ["claim"], ["status", "claim"]]) {
    const config = JSON.parse(bundled);
    for (const field of fields) config.sites[site][field] = config.sites[site][field].split("?")[0];
    expect(() => createLegacyCheckin(config)).toThrow("config_failed");
  }
});

test("MiniMax rejects an out-of-range request timestamp before calling the loader", async () => {
  const clock = spyOn(Date, "now").mockImplementation(() => -1000);
  let calls = 0;
  try {
    const run = actions.run({ site: "minimax-code", now, signal: new AbortController().signal,
      fetch: async () => { calls++; return panel(3); } });
    await expect(run).rejects.toThrow("invalid_request");
    expect(calls).toBe(0);
  } finally { clock.mockRestore(); }
});

test("MiniMax reports a disconnected status or claim as an unanswered request", async () => {
  for (const onClaim of [false, true]) {
    let calls = 0;
    const result = await actions.run({ site: "minimax-code-global", now, signal: new AbortController().signal,
      fetch: async () => {
        calls++;
        if (onClaim && calls === 1) return panel();
        throw new Error(`ECONNRESET ${privateText}`);
      } });
    expect(result).toEqual({ outcome: "failed", reason: "transport", offline: true });
    expect(calls).toBe(onClaim ? 2 : 1);
  }
});

for (const status of [1, 999]) {
  test(`MiniMax follows the upstream claim branch for today's status ${status}`, async () => {
    expect((await execute([panel(status), claim()])).result).toEqual({ outcome: "claimed", credit: 50, streak: 5 });
  });
}

test("MiniMax never posts for a missing, claimed or disabled day", async () => {
  expect((await execute([Response.json({ data: {} })])).result).toEqual({ outcome: "inactive" });
  expect((await execute([Response.json({ data: { days: [{ status: 2, day_no: 2, points: 80 }] } })])).result)
    .toEqual({ outcome: "inactive" });
  expect((await execute([panel(3)])).result).toEqual({ outcome: "done", credit: 800.5, streak: 4 });
  expect((await execute([panel(4)])).result).toEqual({ outcome: "ineligible" });
});

test("MiniMax keeps a concurrent claim and falls back to each panel value independently", async () => {
  expect((await execute([panel(), claim(2, 0, 0)])).result).toEqual({ outcome: "done", credit: 800.5, streak: 4 });
  expect((await execute([panel(), claim(1, 0, 3)])).result).toEqual({ outcome: "claimed", credit: 3, streak: 4 });
  expect((await execute([panel(), claim(2, 6, 0)])).result).toEqual({ outcome: "done", credit: 800.5, streak: 6 });
  for (const n of [0, 3, 99]) {
    expect((await execute([panel(), claim(n)])).result).toEqual({ outcome: "failed", reason: "vendor_refused" });
  }
});

test("MiniMax preserves vendor refusals on both calls including HTTP errors without copying status_msg", async () => {
  for (const http of [200, 400, 500]) for (const onClaim of [false, true]) {
    const refused = Response.json({ base_resp: { status_code: 1406010011, status_msg: `Bearer ${privateText}` },
      data: { days: [{ is_today: true, status: 3 }], claim_result: 1 } }, { status: http });
    expect((await execute(onClaim ? [panel(), refused] : [refused])).result)
      .toEqual({ outcome: "failed", reason: "vendor_refused" });
  }
});

test("MiniMax distinguishes expiration, malformed, oversized and redirected replies on either call", async () => {
  for (const onClaim of [false, true]) {
    for (const [reply, reason] of [
      [new Response(null, { status: 401 }), "sign_in_expired"],
      [new Response(privateText, { status: 200, headers: { "X-Magpie-Sign-In": "ExPiReD" } }), "sign_in_expired"],
      [new Response(privateText), "invalid_reply"], [new Response(null, { status: 502 }), "http_error"],
      [new Response(null, { status: 307 }), "redirect"],
      [new Response("x".repeat(1 + (1 << 20))), "response_too_large"],
      [new Response(null, { headers: { "content-length": "1048577" } }), "response_too_large"],
      [Response.json({ data: { days: [], claim_result: 1 } }, { status: 503 }), "http_error"],
      [Response.json({ data: { days: {}, claim_result: "1" } }), "invalid_reply"],
      [Response.json({ data: { days: [{ is_today: "false" }], claim_result: "1" } }), "invalid_reply"],
    ] as const) {
      expect((await execute(onClaim ? [panel(), reply] : [reply])).result).toEqual({ outcome: "failed", reason });
    }
  }
});
