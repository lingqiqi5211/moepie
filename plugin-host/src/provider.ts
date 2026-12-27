import type { Context } from "./context.ts";
import type { ErrorCode, Fetch, Provider } from "./wire.ts";

export class Refusal extends Error {
  constructor(readonly code: ErrorCode) { super(code); }
}

function configured(context: Context, id: string) {
  const providers = context.config.provider;
  const value = providers && typeof providers === "object" && !Array.isArray(providers) && providers[id];
  return value && typeof value === "object" && !Array.isArray(value) ? value : {};
}

export function providers(context: Context): Provider[] {
  return Array.from(context.owners, ([id, { spec }]) => {
    const { name } = configured(context, id);
    return { id, spec, name: typeof name === "string" ? name : id };
  });
}

function payload(bytes?: Uint8Array<ArrayBuffer>) {
  if (!bytes?.length) return;
  try { return new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(bytes); }
  catch { return bytes; }
}

export async function request(context: Context, params: Fetch, bytes: Uint8Array<ArrayBuffer> | undefined, signal: AbortSignal) {
  const { provider, account, path, method } = params;
  const auth = context.owners.get(provider)?.hooks.auth;
  if (!auth?.loader) throw new Refusal("unsupported");
  if (account || auth.methods?.length) throw new Refusal("account_changed");
  if (params.proxy && params.proxy !== "direct") throw new Refusal("proxy");
  const info = configured(context, provider);
  const options = await auth.loader(async () => undefined, structuredClone(info));
  signal.throwIfAborted();
  const base = options.baseURL || info.api;
  if (typeof base !== "string" || !options.fetch) throw new Refusal("unsupported");
  if (!path.startsWith("/") || path.startsWith("//")) throw new Refusal("invalid_request");
  const url = new URL(base.replace(/\/+$/, "") + path);
  if (url.origin !== new URL(base).origin) throw new Refusal("invalid_request");
  const headers = new Headers(options.headers);
  for (const [key, value] of Object.entries(params.headers)) headers.set(key, value);
  return options.fetch(url.href, { method, headers, body: payload(bytes), signal });
}
