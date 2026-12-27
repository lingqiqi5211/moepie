import { Refusal, slots } from "./accounts.ts";
import { readAuth } from "./auth.ts";
import type { Context } from "./context.ts";
import { configured, list, project } from "./models.ts";
import { methods, object, switches } from "./projection.ts";
import type { Fetch, Provider } from "./wire.ts";
export { Refusal } from "./accounts.ts";

export async function providers(context: Context, signal: AbortSignal): Promise<Provider[]> {
  const metadata = object(context.config.modelsDev);
  const stored = context.accounts ? readAuth() : {};
  return Promise.all(Array.from(context.owners, async ([id, { spec, hooks }]) => {
    const auth = hooks.auth;
    const keys = slots(stored, id);
    const rows = await Promise.all((keys.length ? keys : [""]).map(async key => {
      const end = AbortSignal.any([signal, AbortSignal.timeout(20000)]);
      const selected = key ? await context.accounts!.select(key, auth ?? {}, end) : undefined;
      const load = async () => list(context, id, metadata, await selected?.get(), end);
      const { info, fellBack } = await (selected ? selected.run(load) : load());
      signal.throwIfAborted();
      const models = project(info);
      return { info, fellBack, models, selected };
    }));
    const { info, fellBack } = rows[0]!;
    const merged = new Map<string, ReturnType<typeof project>[number]>();
    const accounts: Provider["accounts"] = [];
    for (const row of rows) {
      for (const model of row.models) if (!merged.has(model.id)) merged.set(model.id, model);
      if (row.selected) {
        const { key, binding, type, accountId } = row.selected;
        accounts.push({ key, binding, type, accountId, fellBack: row.fellBack,
          models: rows.length > 1 && !row.fellBack ? row.models.map(m => m.id) : null });
      }
    }
    return { id, spec, name: info.name, npm: info.npm, methods: methods(auth?.methods), accounts,
      options: switches(auth?.options), models: [...merged.values()], fellBack, decide: info.decide, searches: info.searches,
      usage: typeof auth?.usage === "function", checkin: typeof auth?.checkin === "function" };
  }));
}

function payload(bytes?: Uint8Array<ArrayBuffer>) {
  if (!bytes?.length) return;
  try { return new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(bytes); }
  catch { return bytes; }
}

export async function request(context: Context, params: Fetch, bytes: Uint8Array<ArrayBuffer> | undefined, signal: AbortSignal) {
  const { provider, account } = params;
  const auth = context.owners.get(provider)?.hooks.auth;
  if (!auth?.loader) throw new Refusal("unsupported");
  if (params.proxy && params.proxy !== "direct") throw new Refusal("proxy");
  if (account) {
    if (!params.binding || account.split("#")[0] !== provider || !context.accounts) throw new Refusal("account_changed");
    const selected = await context.accounts.select(account, auth, signal, params.binding);
    return selected.run(() => fetchWith(context, params, bytes, signal, selected.get));
  }
  if (params.binding || auth.methods?.length) throw new Refusal("account_changed");
  return fetchWith(context, params, bytes, signal, async () => undefined);
}

async function fetchWith(context: Context, params: Fetch, bytes: Uint8Array<ArrayBuffer> | undefined,
    signal: AbortSignal, get: () => Promise<unknown>) {
  const { provider, path, method } = params;
  const auth = context.owners.get(provider)!.hooks.auth!;
  const { info } = configured(context, provider, object(context.config.modelsDev));
  const options = await auth.loader!(get, structuredClone(info));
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
