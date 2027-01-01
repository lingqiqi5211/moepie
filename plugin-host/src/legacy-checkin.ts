import { allowsRequest, fail, Failure, live, object, profiles, requester, row, safeCampaignId,
  type Ask, type CheckinFetch, type CheckinInit, type Reason, type Reply } from "./legacy-checkin-http.ts";

export type LegacyResult =
  | { outcome: "claimed" | "done"; credit?: number; streak?: number; until?: string }
  | { outcome: "inactive" | "ineligible" | "own-app" }
  | { outcome: "failed"; reason: Reason; offline?: true };
export type LegacyInput = Readonly<{ site: string; fetch?: CheckinFetch; signal: AbortSignal; now: number }>;

function failed(reason: Reason, offline = false): LegacyResult {
  return offline ? { outcome: "failed", reason, offline: true } : { outcome: "failed", reason };
}
function ok(reply: Reply): boolean { return reply.status >= 200 && reply.status < 300; }
function number(value: unknown): number {
  if (value == null) return 0;
  if (typeof value !== "number" || !Number.isFinite(value) || Math.abs(value) > 1e100) fail("invalid_reply");
  return value;
}
function integer(value: unknown): number {
  const n = number(value);
  if (!Number.isSafeInteger(n)) fail("invalid_reply");
  return n;
}
function flag(value: unknown): boolean {
  if (typeof value !== "boolean") fail("invalid_reply");
  return value;
}
function wbAmount(value: unknown): number {
  if (value === "") return 0;
  if (typeof value === "string") {
    const text = value.trim();
    if (!/^[+-]?(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?$/i.test(text)) fail("invalid_reply");
    return number(Number(text));
  }
  return number(value);
}
function wbStreak(value: unknown): number {
  return integer(Math.trunc(wbAmount(value)));
}
function wbCode(reply: Reply): number {
  const value = reply.json?.code;
  const code = typeof value === "string" && /^-?\d+$/.test(value) ? integer(Number(value)) : integer(value);
  return code || (reply.status === 401 ? 401 : 0);
}
function wbData(reply: Reply) {
  if (!ok(reply)) fail("http_error");
  return row(reply.json?.data);
}

async function wbRefusal(ask: Ask, code: number, streak?: number): Promise<LegacyResult> {
  switch (code) {
    case 1001: return { outcome: "done", ...(streak === undefined ? {} : { streak }) };
    case 1002: return { outcome: "ineligible" };
    case 1003: return { outcome: "inactive" };
    case 401: {
      try {
        const probe = await ask("probe");
        if (wbCode(probe) !== 0) return failed("sign_in_expired");
        wbData(probe);
        return { outcome: "own-app" };
      } catch (error) {
        if (!(error instanceof Failure) || error.reason === "redirect" || error.reason === "response_too_large") throw error;
        return failed("sign_in_expired");
      }
    }
    default: return failed("vendor_refused");
  }
}

async function workbuddy(ask: Ask): Promise<LegacyResult> {
  const status = await ask("status");
  const code = wbCode(status);
  if (code) return wbRefusal(ask, code);
  const data = wbData(status);
  if (!flag(data.active)) return { outcome: "inactive" };
  const streak = wbStreak(data.streak_days);
  if (flag(data.today_checked_in)) return { outcome: "done", credit: wbAmount(data.today_credit), streak };
  const claim = await ask("claim");
  const refused = wbCode(claim);
  if (refused) return wbRefusal(ask, refused, streak);
  const got = wbData(claim);
  return { outcome: "claimed", credit: wbAmount(got.credit), streak: wbStreak(got.streak_days) };
}

function traeReply(reply: Reply) {
  if (reply.status === 400 && !reply.json) fail("plugin_unsupported");
  if (!reply.json) fail(ok(reply) ? "invalid_reply" : "http_error");
  if (reply.json.code == null) fail(ok(reply) ? "invalid_reply" : "http_error");
  const code = integer(reply.json.code);
  if (!ok(reply) && !code) fail("http_error");
  return { code, data: reply.json };
}
function traeRefusal(code: number, claim: boolean): LegacyResult {
  if (code === 1001) return failed("sign_in_expired");
  if (code === 9095) return { outcome: "ineligible" };
  if (code === 9074) return claim ? { outcome: "own-app" } : failed("try_later");
  return failed("vendor_refused");
}
async function trae(ask: Ask): Promise<LegacyResult> {
  const status = traeReply(await ask("status"));
  if (status.code) return traeRefusal(status.code, false);
  if (!flag(status.data.enable)) return { outcome: "inactive" };
  const credit = number(status.data.credits);
  if (flag(status.data.checked_in)) return { outcome: "done", credit };
  const claim = traeReply(await ask("claim"));
  if (claim.code) return traeRefusal(claim.code, true);
  return { outcome: "claimed", credit: number((number(claim.data.credits) || credit) + number(claim.data.extra_credits)) };
}

function miniMaxData(reply: Reply) {
  if (!reply.json) fail(ok(reply) ? "invalid_reply" : "http_error");
  const base = reply.json.base_resp;
  if (base != null && integer(row(base).status_code) !== 0) fail("vendor_refused");
  if (!ok(reply)) fail("http_error");
  return row(reply.json.data);
}

async function miniMax(ask: Ask): Promise<LegacyResult> {
  const { days } = miniMaxData(await ask("status"));
  if (days == null) return { outcome: "inactive" };
  if (!Array.isArray(days)) fail("invalid_reply");
  const today = days.map(value => {
    const day = row(value);
    return { today: flag(day.is_today ?? false), status: integer(day.status),
      credit: number(day.points), streak: integer(day.day_no) };
  }).find(day => day.today);
  if (!today) return { outcome: "inactive" };
  if (today.status === 3) return { outcome: "done", credit: today.credit, streak: today.streak };
  if (today.status === 4) return { outcome: "ineligible" };
  // Upstream tries the claim for every other numeric status, including 1.
  const claimed = miniMaxData(await ask("claim"));
  const result = integer(claimed.claim_result);
  if (result !== 1 && result !== 2) fail("vendor_refused");
  return { outcome: result === 1 ? "claimed" : "done",
    credit: number(claimed.points) || today.credit, streak: integer(claimed.day_no) || today.streak };
}

const maxTime = 253_402_300_799_999; // last millisecond in year 9999
const maxClaims = 32;
function qoderTime(value: unknown): number {
  const n = number(value);
  const ms = Math.trunc(n) * (n > 1e12 ? 1 : 1000);
  return Math.abs(ms) <= maxTime ? ms : NaN;
}
function qoderReply(reply: Reply) {
  if (reply.oldQoder) fail("plugin_unsupported");
  if (!ok(reply)) fail("http_error");
  return row(reply.json);
}
function dailyCampaigns(reply: Reply, now: number) {
  const list = qoderReply(reply).campaigns;
  if (!Array.isArray(list)) fail("invalid_reply");
  return list.map(row).filter(c => c.actionType === "CLAIM_BENEFIT").map(c => {
    const end = qoderTime(c.endAt);
    return { id: c.campaignId, status: c.claimStatus, end, active: qoderTime(c.startAt) <= now && now < end,
      credit: number(object(c.benefit)?.amount) };
  });
}
async function qoder(ask: Ask, now: number): Promise<LegacyResult> {
  const daily = dailyCampaigns(await ask("status"), now);
  if (!daily.length) return { outcome: "inactive" };
  const pending = daily.filter(c => c.status === "CLAIMABLE" && c.id != null && c.id !== "");
  if (pending.length > maxClaims) fail("campaign_limit");
  if (pending.some(c => !safeCampaignId(c.id))) fail("unsafe_campaign_id");
  const end = daily.reduce((earliest, c) => c.active ? Math.min(earliest, c.end) : earliest, Infinity);
  const until = Number.isFinite(end) ? { until: new Date(end).toISOString() } : {};
  let credit = 0, claimed = 0;
  let lastFailure: Reason | undefined;
  for (const c of pending) {
    try {
      if (typeof c.id !== "string") fail("unsafe_campaign_id");
      const reply = qoderReply(await ask("claim", c.id));
      const claim = reply.data == null ? reply : row(reply.data);
      if (claim.status !== "CLAIMED") fail("vendor_refused");
      const amount = number(object(claim.benefit)?.amount);
      credit += amount > 0 ? amount : c.credit;
      claimed++;
    } catch (error) {
      if (!(error instanceof Failure) || error.reason === "redirect" || error.reason === "response_too_large") throw error;
      lastFailure = error.reason;
    }
  }
  if (lastFailure) return failed(lastFailure);
  if (claimed) return { outcome: "claimed", credit: number(credit), ...until };
  const done = daily.find(c => c.active && c.status === "CLAIMED");
  return done ? { outcome: "done", credit: done.credit, ...until } : failed("try_later");
}

export function createLegacyCheckin(bundled: unknown) {
  const fixed = profiles(bundled);
  return {
    allows(site: string, url: string, init: CheckinInit, signal: AbortSignal): boolean {
      const profile = fixed.get(site);
      return !!profile && allowsRequest(profile, url, init, signal);
    },
    async run({ site, fetch, signal, now }: LegacyInput): Promise<LegacyResult> {
      live(signal);
      const profile = fixed.get(site);
      if (!profile || !fetch) return failed("unsupported");
      if (!Number.isSafeInteger(now) || now < 0 || now > maxTime) return failed("invalid_reply");
      const ask = requester(profile, fetch, signal);
      try {
        const result = await (profile.kind === "workbuddy" ? workbuddy(ask) : profile.kind === "trae" ? trae(ask) :
          profile.kind === "minimax" ? miniMax(ask) : qoder(ask, now));
        live(signal);
        return result;
      } catch (error) {
        live(signal);
        if (error instanceof Failure) return failed(error.reason, error.offline);
        throw error;
      }
    },
  };
}
