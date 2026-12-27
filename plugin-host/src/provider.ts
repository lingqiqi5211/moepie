import { Refusal, slots } from "./accounts.ts";
import { publicOnly, readAuth } from "./auth.ts";
import { publicSeat } from "./public.ts";
import type { Context } from "./context.ts";
import { configured, endpoint, list, project } from "./models.ts";
import { methods, object, switches, text } from "./projection.ts";
import { through } from "./route.ts";
import { fetchWith } from "./transport.ts";
import type { Fetch, Provider, Target } from "./wire.ts";
export { Refusal } from "./accounts.ts";

function limit(value: unknown) {
  return typeof value === "number" && Number.isInteger(value) && value > 0 ? Math.min(value, 1000) : 0;
}

function icon(value: unknown) {
  const raw = text(value).trim();
  if (raw.length > (3 << 19)) return "";
  if (/^data:image\//i.test(raw)) return raw;
  return /^https:\/\//i.test(raw) ? endpoint(raw) : "";
}

export async function providers(context: Context, signal: AbortSignal, proxies: Record<string,Record<string,string>> = {}): Promise<Provider[]> {
  const metadata = object(context.config.modelsDev);
  const switchesAtStart = context.switches;
  const stored = !publicOnly && context.accounts ? readAuth() : {};
  return Promise.all(Array.from(context.owners, async ([id, { spec, hooks, manifest }]) => {
    const auth = hooks.auth;
    const keys = slots(stored, id);
    const routes = Object.hasOwn(proxies, id) ? proxies[id] : undefined;
    const rows = await Promise.all((keys.length ? keys : [""]).map(key => through(routes?.[key] ?? routes?.[""] ?? "", async () => {
      const end = AbortSignal.any([signal, AbortSignal.timeout(20000)]);
      const selected = publicOnly ? await publicSeat(context, id, end) :
        key ? await context.accounts!.select(key, auth ?? {}, end) : undefined;
      const load = async () => list(context, id, metadata, await selected?.get(), end);
      const { info, fellBack } = await (selected ? selected.run(load) : load());
      signal.throwIfAborted();
      if (!fellBack && context.switches === switchesAtStart) {
        context.infos.set(key || id, { binding: selected?.binding ?? "", info });
      }
      const models = project(info);
      return { info, fellBack, models, selected };
    })));
    const { info, fellBack } = rows[0]!;
    const merged = new Map<string, ReturnType<typeof project>[number]>();
    const accounts: Provider["accounts"] = [];
    for (const row of rows) {
      for (const model of row.models) if (!merged.has(model.id)) merged.set(model.id, model);
      if (row.selected) {
        const { key, binding, seat, type, accountId } = row.selected;
        accounts.push({ key, binding, seat, type, accountId, ...(publicOnly ? { public: true } : {}), fellBack: row.fellBack,
          models: rows.length > 1 && !row.fellBack ? row.models.map(m => m.id) : null });
      }
    }
    return { id, spec, name: info.name, npm: info.npm, methods: methods(auth?.methods), accounts,
      options: switches(auth?.options), models: [...merged.values()], fellBack, decide: info.decide, searches: info.searches,
      api: endpoint(info.api), single: auth?.single === true, icon: icon(auth?.icon) || icon(manifest?.icon),
      maxConcurrency: limit(auth?.maxConcurrency) || limit(manifest?.maxConcurrency),
      maxAccounts: limit(auth?.maxAccounts) || limit(manifest?.maxAccounts),
      usage: typeof auth?.usage === "function", checkin: typeof auth?.checkin === "function" };
  }));
}

function infoFor(context: Context, provider: string, account: string, binding: string) {
  const saved = context.infos.get(account || provider);
  if (saved?.binding === binding) return saved.info;
  return configured(context, provider, object(context.config.modelsDev)).info;
}

async function select(context: Context, target: Target, signal: AbortSignal) {
  const { provider, account, binding } = target;
  const auth = context.owners.get(provider)?.hooks.auth;
  if (!auth) throw new Refusal("unsupported");
  if (!binding || !account || account.split("#")[0] !== provider || !context.accounts) throw new Refusal("account_changed");
  if (publicOnly) {
    const selected = context.publicSeats.get(provider);
    if (account !== provider || selected?.binding !== binding) throw new Refusal("account_changed");
    return selected;
  }
  return context.accounts.select(account, auth, signal, binding);
}

export async function quota(context: Context, method: "usage" | "checkin", target: Target, signal: AbortSignal) {
  const auth = context.owners.get(target.provider)?.hooks.auth;
  if (!auth?.[method]) throw new Refusal("unsupported");
  const selected = await select(context, target, signal);
  const info = infoFor(context, target.provider, target.account, selected.binding);
  signal.throwIfAborted();
  const value = await selected.run(() => auth[method]!(selected.get, JSON.parse(JSON.stringify(info))));
  signal.throwIfAborted();
  await selected.get(); // Reject a result for an account replaced during the hook.
  return value;
}

export async function request(context: Context, params: Fetch, bytes: Uint8Array<ArrayBuffer> | undefined, signal: AbortSignal) {
  const { provider, account } = params;
  const auth = context.owners.get(provider)?.hooks.auth;
  if (!auth) throw new Refusal("unsupported");
  if (publicOnly && !account) throw new Refusal("account_changed");
  if (account) {
    const selected = await select(context, { ...params, binding: params.binding ?? "" }, signal);
    const info = infoFor(context, provider, account, selected.binding);
    return selected.run(() => fetchWith(context, info, { ...params, binding: selected.binding }, bytes, signal, selected.get));
  }
  if (params.binding || auth.methods?.length) throw new Refusal("account_changed");
  return fetchWith(context, infoFor(context, provider, "", ""), params, bytes, signal, async () => undefined);
}
