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

export function routedFetch(send: typeof fetch) {
  return Object.assign(async (input: Parameters<typeof fetch>[0], init?: RequestInit) => {
    if (input instanceof Request) {
      const headers = input.headers;
      if (internal.some(key => headers.has(key))) input = new Request(input, { headers: filtered(headers) });
    }
    if (init?.headers) init = { ...init, headers: filtered(init.headers) };
    const choice = current.getStore();
    if (!choice || (init && "proxy" in init)) return send(input, init);
    const url = new URL(input instanceof Request ? input.url : String(input));
    const proxy = choice === "direct" || local(url.hostname) ? "" : choice;
    try { return await send(input, { ...init, proxy }); }
    catch (error) {
      if (proxy && !init?.signal?.aborted && !(error instanceof Error && error.name === "AbortError")) {
        throw new Refusal("proxy");
      }
      throw error;
    }
  }, send);
}
