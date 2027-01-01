import { AsyncLocalStorage } from "node:async_hooks";
import { lookup } from "node:dns/promises";
import { BlockList, isIP } from "node:net";
import { Refusal } from "./accounts.ts";
import type { CheckinInit } from "./legacy-checkin-http.ts";
import type { ProxyPolicy } from "./wire.ts";

// The entire route belongs to the operation. Simultaneous login callbacks,
// renewals and streams share this process and its environment.
const current = new AsyncLocalStorage<{ choice: string; global?: ProxyPolicy }>();
export function through<T>(choice: string, work: () => T, global?: ProxyPolicy) {
  return current.run({ choice: address(choice), global }, work);
}

function address(choice: string) {
  if (!choice || choice === "direct") return choice;
  const raw = choice.includes("://") ? choice : `http://${choice}`;
  const url = URL.parse(raw);
  if (!url || !["http:", "https:", "socks5:", "socks5h:"].includes(url.protocol) || !url.hostname ||
      url.search || url.hash || (url.pathname && url.pathname !== "/") || /[\r\n\t]/.test(raw)) throw new Refusal("proxy");
  return raw;
}

const hostName = (hostname: string) => hostname.toLowerCase().replace(/\.$/, "").replace(/^\[|\]$/g, "");
const ipFamily = (name: string) => isIP(name) === 6 ? "ipv6" : "ipv4";
const loopback = new BlockList();
loopback.addSubnet("127.0.0.0", 8);
loopback.addAddress("::1", "ipv6");
const local = (name: string) => name === "localhost" || name.endsWith(".localhost") || loopback.check(name, ipFamily(name));

const privateNetwork = new BlockList();
for (const [ip, bits] of [["10.0.0.0", 8], ["172.16.0.0", 12], ["192.168.0.0", 16], ["169.254.0.0", 16],
  ["100.64.0.0", 10], ["fc00::", 7], ["fe80::", 10]] as const) privateNetwork.addSubnet(ip, bits, ipFamily(ip));
const privateIP = (ip: string) => privateNetwork.check(ip, ipFamily(ip)) || loopback.check(ip, ipFamily(ip));
const seen = new Map<string, { until: number; lan: Promise<boolean> }>();

function onLAN(name: string) {
  if (isIP(name)) return privateIP(name);
  if (name.endsWith(".local")) return true;
  const prior = seen.get(name);
  if (prior && prior.until > Date.now()) return prior.lan;
  const lan = new Promise<boolean>(resolve => {
    const timer = setTimeout(() => resolve(false), 400);
    void lookup(name, { all: true }).then(
      ips => resolve(ips.length > 0 && ips.every(({ address }) => privateIP(address))), () => resolve(false),
    ).finally(() => clearTimeout(timer));
  });
  if (seen.size >= 256) seen.clear();
  seen.set(name, { until: Date.now() + 60_000, lan });
  return lan;
}

function inNetwork(name: string, entry: string) {
  const [ip, bits, extra] = entry.split("/", 3);
  const family = isIP(name);
  if (extra != null || !family || !ip || ip.includes("%") || isIP(ip) !== family || !bits || !/^\d+$/.test(bits)) return false;
  const prefix = Number(bits);
  if (prefix > (family === 6 ? 128 : 32)) return false;
  const block = new BlockList();
  block.addSubnet(ip, prefix, ipFamily(ip));
  return block.check(name, ipFamily(name));
}

function bypass(name: string, url: URL, { bypass, system }: ProxyPolicy) {
  return bypass.some(raw => {
    let entry = raw.trim().toLowerCase();
    if (!entry) return false;
    if (entry === "*") return true;
    if (system && entry === "<local>") return !isIP(name) && !name.includes(".");
    if (!system) {
      if (entry.includes("/")) return inNetwork(name, entry);
      // An unbracketed IPv6 literal has no port, even when its last word is numeric.
      const port = /^(\[[^\]]+\]|[^:]+):(\d+)$/.exec(entry);
      if (port) {
        const actual = url.port || (url.protocol === "https:" ? "443" : url.protocol === "http:" ? "80" : "");
        if (!actual || Number(port[2]) !== Number(actual)) return false;
        entry = port[1]!;
      }
      if (entry.startsWith("[") && entry.endsWith("]")) entry = entry.slice(1, -1);
      if (isIP(entry) === 6) return inNetwork(name, `${entry}/128`);
    }
    const domain = entry.replace(/^\*?\./, "");
    return name === domain || ((!system || domain !== entry) && name.endsWith(`.${domain}`));
  });
}

const socks = (proxy: string) => /^socks5h?:/i.test(proxy);

// Child clients parse NO_PROXY themselves. Only platform exceptions use the
// Windows <local> token and wildcard syntax translated by the legacy host.
function childBypass(policy?: ProxyPolicy) {
  const names = new Set(["localhost", "127.0.0.1", "::1"]);
  for (const raw of policy?.bypass ?? []) {
    const entry = raw.trim();
    const name = policy?.system ? entry.replace(/^\*/, "") : entry;
    if (name && !(policy?.system && name.toLowerCase() === "<local>")) names.add(name);
  }
  return [...names].join(",");
}

// Apply the same selected route to one child. A plugin's own proxy wins, even
// on a direct seat. Never switch Bun's process-wide proxy between requests.
export function childEnvironment(source: object): Record<string, unknown> {
  const env: Record<string, unknown> = { ...source };
  const scope = current.getStore();
  if (!scope || scope.choice === "direct") return env;
  const keys = Object.keys(env);
  if (keys.some(k => /^(?:http|https|all)_proxy$/i.test(k) && env[k])) return env;
  const present = new Set(keys.map(k => k.toUpperCase()));
  const set = (key: string, value: string) => {
    if (!value || present.has(key)) return;
    env[key] = value;
    if (process.platform !== "win32" && key !== "NODE_USE_ENV_PROXY") env[key.toLowerCase()] = value;
  };
  const inherit = (raw = "") => {
    const via = scope.choice || address(raw);
    if (socks(via)) throw new Refusal("proxy");
    return via === "direct" ? "" : via;
  };
  const http = inherit(scope.global?.http), https = inherit(scope.global?.https);
  set("HTTP_PROXY", http);
  set("HTTPS_PROXY", https);
  if (http || https) {
    set("NO_PROXY", childBypass(scope.choice ? undefined : scope.global));
    set("NODE_USE_ENV_PROXY", "1");
  }
  return env;
}

async function proxyFor(url: URL, { choice, global }: NonNullable<ReturnType<typeof current.getStore>>) {
  const name = hostName(url.hostname);
  if (choice === "direct" || local(name)) return "";
  if (choice) return choice;
  if (!global || bypass(name, url, global)) return "";
  const candidate = url.protocol === "https:" ? global.https : url.protocol === "http:" ? global.http : "";
  if (!candidate || candidate === "direct") return "";
  const proxy = address(candidate);
  // A relay is an HTTP proxy to Bun, but the SOCKS peer owns DNS. Literal
  // LAN and .local exemptions still apply without consulting a resolver.
  const remoteDNS = url.protocol === "https:" ? global.httpsSocks : global.httpSocks;
  if (socks(proxy) || (remoteDNS && !isIP(name) && !name.endsWith(".local"))) return proxy;
  return await onLAN(name) ? "" : proxy;
}

const internal = ["x-magpie-work-dir", "x-magpie-work-git", "x-magpie-fallback", "x-magpie-conversation"];
function filtered(headers: RequestInit["headers"]) {
  const result = new Headers(headers);
  for (const key of internal) result.delete(key);
  return result;
}

// Bun drops Authorization on an origin change, but forwards SDK keys and
// replays a POST on 307/308. Keep follow inside the original routing scope.
const entity = ["content-encoding", "content-language", "content-location", "content-type", "content-length", "transfer-encoding"];
type Options = RequestInit & { proxy?: unknown };
const fixedKeys = new Set(["method", "headers", "body", "signal", "redirect", "credentials"]);
const fixedCheckin = new AsyncLocalStorage<null | {
  signature: string | null; timestamp: string | null;
  url: string; method: string; body?: string; signal: AbortSignal; check: () => void; open: boolean; used: boolean;
}>();

// A legacy loader may prepare options here, but cannot make its own
// routed requests outside the fixed operation, including from late timers.
export function preparingCheckin<T>(work: () => T) {
  return fixedCheckin.run(null, work);
}

export async function throughCheckinFetch(url: string, init: CheckinInit, check: () => void, work: () => Promise<Response>) {
  const fixed = { url, method: init.method, body: init.body, signal: init.signal, check, open: true, used: false,
    signature: init.headers.get("x-signature"), timestamp: init.headers.get("x-timestamp") };
  try {
    const response = await fixedCheckin.run(fixed, work);
    if (fixed.used) return response;
    void response.body?.cancel().catch(() => {});
    throw new Refusal("unsupported");
  } finally {
    fixed.open = false;
  }
}
async function follow(send: typeof fetch, input: Parameters<typeof fetch>[0], init: Options, origin: URL) {
  const original = input instanceof Request ? input : undefined;
  if ((init.redirect ?? original?.redirect ?? "follow") !== "follow") return send(input, init);
  const signal = init.signal ?? original?.signal;
  let method = (init.method ?? original?.method ?? "GET").toUpperCase();
  let headers = init.headers ?? original?.headers;
  let body = init.body;
  // A Request exposes only a stream, even if constructed with a string. Do
  // not clone or buffer that stream to find out whether it could be replayed.
  let oneShot = body == null ? original?.body != null : !(typeof body === "string" || body instanceof Blob ||
    body instanceof ArrayBuffer || ArrayBuffer.isView(body) || body instanceof URLSearchParams);
  let url = origin;
  let options: Options = { ...init, redirect: "manual" };
  for (let hops = 0; ; hops++) {
    signal?.throwIfAborted();
    const response = await send(input, options);
    const code = response.status;
    const location = response.headers.get("location");
    if (![301, 302, 303, 307, 308].includes(code) || location === null) {
      if (hops) Object.defineProperty(response, "redirected", { value: true });
      return response;
    }
    await response.body?.cancel().catch(() => {});
    signal?.throwIfAborted();
    const next = URL.parse(location, url.href);
    if (hops >= 9 || !location || !next || next.origin !== origin.origin || next.protocol !== origin.protocol || next.username || next.password) {
      throw new Refusal("refused");
    }
    if ((code === 303 && method !== "HEAD" && method !== "GET") || ((code === 301 || code === 302) && method === "POST")) {
      method = "GET";
      body = undefined;
      oneShot = false;
      headers = new Headers(headers);
      for (const key of entity) headers.delete(key);
    }
    if (oneShot) throw new Refusal("refused");
    next.hash = "";
    input = url = next;
    options = { ...options, headers, method, body, signal };
  }
}

export function routedFetch(send: typeof fetch) {
  return Object.assign(async (input: Parameters<typeof fetch>[0], init?: RequestInit) => {
    if (input instanceof Request) {
      const headers = input.headers;
      if (internal.some(key => headers.has(key))) input = new Request(input, { headers: filtered(headers) });
    }
    if (init?.headers) init = { ...init, headers: filtered(init.headers) };
    const scope = current.getStore();
    const fixed = fixedCheckin.getStore();
    if (fixed === null) throw new Refusal("refused");
    if (fixed) {
      const headers = new Headers(init?.headers);
      if (!scope || !fixed.open || fixed.used || input !== fixed.url || !init ||
          init.method !== fixed.method || init.body !== fixed.body || init.signal !== fixed.signal ||
          init.redirect !== "manual" || init.credentials !== "omit" || headers.has("host") ||
          (fixed.signature !== null && (headers.get("x-signature") !== fixed.signature ||
            headers.get("x-timestamp") !== fixed.timestamp)) || Object.keys(init).some(key => !fixedKeys.has(key))) {
        throw new Refusal("refused");
      }
      fixed.check();
      fixed.used = true;
    }
    if (!scope) return send(input, init);
    const url = new URL(input instanceof Request ? input.url : String(input));
    if (url.username || url.password) throw new Refusal("refused");
    if (init && "proxy" in init) return follow(send, input, init, url);
    const proxy = await proxyFor(url, scope);
    if (socks(proxy)) throw new Refusal("proxy");
    const signal = init?.signal ?? (input instanceof Request ? input.signal : undefined);
    signal?.throwIfAborted();
    if (fixed && !fixed.open) throw new Refusal("cancelled");
    fixed?.check();
    try { return await follow(send, input, { ...init, proxy }, url); }
    catch (error) {
      if (error instanceof Refusal) throw error;
      if (proxy && !signal?.aborted && !(error instanceof Error && error.name === "AbortError")) {
        throw new Refusal("proxy");
      }
      throw error;
    }
  }, send);
}
