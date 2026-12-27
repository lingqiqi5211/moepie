import { AsyncLocalStorage } from "node:async_hooks";
import { Refusal } from "./accounts.ts";

// An explicit route belongs to the operation. Never swap process.env between
// calls: simultaneous login callbacks, renewals and streams share this process.
const current = new AsyncLocalStorage<string>();
export function through<T>(choice: string, work: () => T) {
  if (choice && choice !== "direct") {
    const url = URL.parse(choice);
    if (!url || !["http:", "https:", "socks5:", "socks5h:"].includes(url.protocol) || !url.hostname ||
        url.search || url.hash || (url.pathname && url.pathname !== "/")) throw new Refusal("proxy");
  }
  return current.run(choice, work);
}

const local = (hostname: string) => {
  const name = hostname.toLowerCase().replace(/\.$/, "");
  return name === "localhost" || name.endsWith(".localhost") || name === "[::1]" || /^127\.\d+\.\d+\.\d+$/.test(name)
    || /^\[::ffff:7f[\da-f]{2}:[\da-f]+\]$/.test(name);
};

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
    const choice = current.getStore();
    if (choice === undefined) return send(input, init);
    const url = new URL(input instanceof Request ? input.url : String(input));
    if (url.username || url.password) throw new Refusal("refused");
    if (init && "proxy" in init) return follow(send, input, init, url);
    const proxy = choice === "direct" || local(url.hostname) ? "" : choice;
    try { return await follow(send, input, { ...init, proxy }, url); }
    catch (error) {
      if (error instanceof Refusal) throw error;
      const signal = init?.signal ?? (input instanceof Request ? input.signal : undefined);
      if (proxy && !signal?.aborted && !(error instanceof Error && error.name === "AbortError")) {
        throw new Refusal("proxy");
      }
      throw error;
    }
  }, send);
}
