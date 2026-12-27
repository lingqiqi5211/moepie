import type { Context } from "./context.ts";
import { configured, list, project } from "./models.ts";
import { methods, object, switches } from "./projection.ts";
import type { ErrorCode, Fetch, Provider } from "./wire.ts";

export class Refusal extends Error {
  constructor(readonly code: ErrorCode) { super(code); }
}

export async function providers(context: Context, signal: AbortSignal): Promise<Provider[]> {
  const metadata = object(context.config.modelsDev);
  return Promise.all(Array.from(context.owners, async ([id, { spec, hooks }]) => {
    const auth = hooks.auth;
    const timeout = AbortSignal.timeout(20000);
    const { info, fellBack } = await list(context, id, metadata, undefined, AbortSignal.any([signal, timeout]));
    signal.throwIfAborted();
    return { id, spec, name: info.name, npm: info.npm, methods: methods(auth?.methods),
      options: switches(auth?.options), models: project(info), fellBack, decide: info.decide, searches: info.searches,
      usage: typeof auth?.usage === "function", checkin: typeof auth?.checkin === "function" };
  }));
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
  const { info } = configured(context, provider, object(context.config.modelsDev));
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
