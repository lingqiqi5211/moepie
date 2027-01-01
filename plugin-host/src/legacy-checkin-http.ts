import { createHash } from "node:crypto";
import { Refusal } from "./auth-commit.ts";

const sites = ["workbuddy", "trae-cn", "qoder", "qoder-cn", "minimax-code", "minimax-code-global"] as const;
type Site = typeof sites[number];
type Kind = "workbuddy" | "trae" | "qoder" | "minimax";
type Operation = "status" | "claim" | "probe";
type Method = "GET" | "POST";
export type Row = Record<string, unknown>;
export type Reason = "unsupported" | "sign_in_expired" | "plugin_unsupported" | "vendor_refused" |
  "try_later" | "http_error" | "invalid_reply" | "transport" | "redirect" | "response_too_large" |
  "unsafe_campaign_id" | "campaign_limit";

export class Failure extends Error {
  constructor(readonly reason: Reason, readonly offline = false) { super(reason); }
}
export function fail(reason: Reason): never { throw new Failure(reason); }
export function object(value: unknown): Row | undefined {
  return value !== null && typeof value === "object" && !Array.isArray(value) ? value as Row : undefined;
}
export function row(value: unknown): Row { return object(value) ?? fail("invalid_reply"); }
export function live(signal: AbortSignal) {
  if (signal.aborted) throw new Refusal("cancelled");
}

export type CheckinInit = Readonly<{
  method: Method; headers: Headers; body?: "{}"; signal: AbortSignal;
  redirect: "manual"; credentials: "omit";
}>;
export type CheckinFetch = (url: string, init: CheckinInit) => Promise<Response>;
export type Reply = { status: number; json?: Row; oldQoder: boolean };
export type Ask = (op: Operation, id?: string) => Promise<Reply>;
type Profile = { kind: Kind; status: string; claim: string; probe?: string; userAgent?: string };

function configError(): never { throw new Refusal("config_failed"); }
function configUrl(value: unknown): URL {
  if (typeof value !== "string") configError();
  const url = URL.parse(value);
  if (!url || url.href !== value || url.protocol !== "https:" || url.port || url.username || url.password ||
      url.hash || !/^\/[a-zA-Z0-9_/-]+$/.test(url.pathname) || url.pathname.includes("//")) configError();
  return url;
}

export function profiles(data: unknown): ReadonlyMap<string, Profile> {
  const config = object(data);
  const entries = object(config?.sites);
  if (config?.version !== 1 || !entries || Object.keys(entries).length !== sites.length) configError();
  const result = new Map<Site, Profile>();
  for (const site of sites) {
    const entry = Object.hasOwn(entries, site) ? object(entries[site]) : undefined;
    if (!entry) configError();
    const kind: Kind = site === "workbuddy" ? "workbuddy" : site === "trae-cn" ? "trae" :
      site === "qoder" || site === "qoder-cn" ? "qoder" : "minimax";
    const status = configUrl(entry.status);
    if (status.search !== (kind === "minimax" ? "?timezone_id=Asia%2FShanghai" : "")) configError();
    if (typeof entry.claim !== "string") configError();
    if (kind === "qoder") {
      if (entry.claim !== `${status.href}/{campaignId}/claim`) configError();
    } else {
      const claim = configUrl(entry.claim);
      if (claim.origin !== status.origin || claim.search !== status.search || claim.href === status.href) configError();
    }
    const profile: Profile = { kind, status: status.href, claim: entry.claim };
    if (kind === "workbuddy") {
      const probe = configUrl(entry.probe);
      const ua = entry.userAgent;
      if (probe.origin !== status.origin || probe.search || probe.href === status.href || probe.href === entry.claim ||
          typeof ua !== "string" || ua.trim() !== ua || !/^WorkBuddy\/\d+\.\d+\.\d+$/.test(ua)) configError();
      profile.probe = probe.href;
      profile.userAgent = ua;
    } else if (entry.probe !== undefined || entry.userAgent !== undefined) {
      configError();
    }
    result.set(site, profile);
  }
  return result;
}

export function safeCampaignId(id: unknown): id is string {
  return typeof id === "string" && id.length >= 1 && id.length <= 128 && id !== "." && id !== ".." &&
    !/[^A-Za-z0-9._~-]/.test(id);
}
function claimUrl(profile: Profile, id: string): string {
  if (!safeCampaignId(id)) fail("unsafe_campaign_id");
  return profile.claim.replace("{campaignId}", encodeURIComponent(id));
}
function statusMethod(profile: Profile): Method {
  return profile.kind === "qoder" || profile.kind === "minimax" ? "GET" : "POST";
}
// MiniMax's legacy web protocol, as in magpie's minimax_checkin.go. The
// account's plugin supplies authentication separately, inside the host.
const miniMaxWebSalt = "I*7Cf%WZ#S&%1RlZJ&C2";
function headers(profile: Profile, method: Method, seconds: string): Headers {
  const h = new Headers({ accept: "application/json", "content-type": "application/json" });
  if (profile.kind === "minimax") {
    const body = method === "POST" ? "{}" : "";
    const signature = createHash("md5").update(seconds + miniMaxWebSalt + body).digest("hex");
    h.set("x-timestamp", seconds);
    h.set("x-signature", signature);
  }
  if (profile.userAgent) h.set("user-agent", profile.userAgent);
  return h;
}
const initKeys = new Set(["method", "headers", "body", "signal", "redirect", "credentials"]);

export function allowsRequest(profile: Profile, url: string, init: CheckinInit, signal: AbortSignal): boolean {
  if (signal.aborted || init.signal !== signal || init.redirect !== "manual" || init.credentials !== "omit" ||
      Object.keys(init).some(key => !initKeys.has(key)) || !(init.headers instanceof Headers)) return false;
  const method = init.method;
  if (method !== "GET" && method !== "POST") return false;
  if (init.body !== (method === "POST" ? "{}" : undefined)) return false;
  const seconds = init.headers.get("x-timestamp") ?? "";
  if (profile.kind === "minimax" && !/^\d{1,12}$/.test(seconds)) return false;
  const expected = [...headers(profile, method, seconds)];
  if ([...init.headers].length !== expected.length || expected.some(([key, value]) => init.headers.get(key) !== value)) return false;
  if (url === profile.status) return method === statusMethod(profile);
  if (method !== "POST") return false;
  if (profile.kind !== "qoder") return url === profile.claim || url === profile.probe;
  const prefix = `${profile.status}/`;
  if (!url.startsWith(prefix) || !url.endsWith("/claim")) return false;
  const id = url.slice(prefix.length, -"/claim".length);
  return safeCampaignId(id) && url === claimUrl(profile, id);
}

const maxBytes = 1 << 20;
function discard(response: Response) { void response.body?.cancel().catch(() => {}); }

async function readBody(response: Response, signal: AbortSignal): Promise<string> {
  const declared = response.headers.get("content-length");
  if (declared && /^\d+$/.test(declared) && Number(declared) > maxBytes) {
    discard(response);
    fail("response_too_large");
  }
  const reader = response.body?.getReader();
  if (!reader) return "";
  const stop = () => { void reader.cancel().catch(() => {}); };
  signal.addEventListener("abort", stop, { once: true });
  let size = 0;
  let text = "";
  const decoder = new TextDecoder("utf-8", { fatal: true });
  try {
    live(signal);
    for (;;) {
      const part = await reader.read();
      live(signal);
      if (part.done) return text + decoder.decode();
      size += part.value.byteLength;
      if (size > maxBytes) fail("response_too_large");
      text += decoder.decode(part.value, { stream: true });
    }
  } catch (error) {
    stop();
    live(signal);
    if (error instanceof Failure) throw error;
    return fail("invalid_reply");
  } finally {
    signal.removeEventListener("abort", stop);
    reader.releaseLock();
  }
}

function parse(text: string): Row | undefined {
  try { return object(JSON.parse(text)); } catch { return undefined; }
}
const offline = /\b(?:ECONNRESET|ECONNREFUSED|ETIMEDOUT|ENOTFOUND|EAI_AGAIN|EHOSTUNREACH|ENETUNREACH|ConnectionRefused|ConnectionClosed|FailedToOpenSocket)\b|Unable to connect|socket connection was closed unexpectedly/;

async function send(fetch: CheckinFetch, url: string, init: CheckinInit): Promise<Response> {
  let response: Response;
  try { response = await fetch(url, init); }
  catch (error) {
    live(init.signal);
    if (error instanceof Refusal) throw new Refusal(error.code);
    const info = object(error);
    const cause = object(info?.cause);
    const knownOffline = [info?.code, cause?.code, info?.message]
      .some(value => typeof value === "string" && offline.test(value.slice(0, 256)));
    throw new Failure("transport", knownOffline);
  }
  if (init.signal.aborted) { discard(response); live(init.signal); }
  return response;
}

export function requester(profile: Profile, fetch: CheckinFetch, signal: AbortSignal): Ask {
  return async (op, id) => {
    live(signal);
    const url = op === "status" ? profile.status : op === "probe" ? profile.probe :
      profile.kind === "qoder" ? claimUrl(profile, id ?? "") : profile.claim;
    const method = op === "status" ? statusMethod(profile) : "POST";
    const seconds = String(Math.floor(Date.now() / 1000));
    const init: CheckinInit = { method, headers: headers(profile, method, seconds), signal, redirect: "manual", credentials: "omit",
      ...(method === "POST" ? { body: "{}" as const } : {}) };
    if (!url || !allowsRequest(profile, url, init, signal)) throw new Refusal("invalid_request");
    const response = await send(fetch, url, init);
    const status = response.status;
    if (response.redirected || response.type === "opaqueredirect" || (response.url && response.url !== url) ||
        (status >= 300 && status < 400)) {
      discard(response);
      return fail("redirect");
    }
    if (profile.kind !== "workbuddy" && (status === 401 || (profile.kind === "qoder" && status === 403) ||
        response.headers.get("x-magpie-sign-in")?.toLowerCase() === "expired")) {
      discard(response);
      return fail("sign_in_expired");
    }
    const text = await readBody(response, signal);
    live(signal);
    return { status, json: parse(text), oldQoder: profile.kind === "qoder" && status === 404 &&
      text.includes("only chat completions") };
  };
}
