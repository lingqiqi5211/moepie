import { AsyncLocalStorage } from "node:async_hooks";
import { piSeat, Refusal } from "./accounts.ts";
import type { Hooks } from "./context.ts";
import { answer, failure, type Event, type Vendor } from "./pi-answer.ts";
import { contextOf, history, ImageInputError, optionsOf, type Model, type Thinking } from "./pi-input.ts";
import { object, text, type ObjectMap } from "./projection.ts";

export type OAuth = {
  name?: string; loginLabel?: string;
  login(interaction: ObjectMap): Promise<ObjectMap>;
  refresh?(credential: ObjectMap): Promise<ObjectMap>;
};
export type Runtime = {
  getProvider(id: string): { name?: string; auth?: { oauth?: OAuth; apiKey?: unknown }; refreshModels?: unknown } | undefined;
  getModel(id: string, name: string): Model | undefined;
  getModels(id: string): Model[];
  getAvailable(id: string): Promise<Model[]>;
  refresh(options: ObjectMap): Promise<{ errors?: Map<string, unknown> }>;
  streamSimple(model: Model, context: ObjectMap, options: ObjectMap): AsyncIterable<Event>;
  registerProvider(name: string, config: unknown): void;
  registerNativeProvider(provider: unknown): void;
  unregisterProvider(name: string): void;
  registerVirtualModel?(definition: unknown): void;
  unregisterVirtualModel?(id: string, name: string): void;
};

type Selection = { id: string; seat: ReturnType<typeof piSeat> };
const selected = new AsyncLocalStorage<Selection>();
function credential(value: ObjectMap) {
  if (value.type === "oauth") return structuredClone(value);
  if (value.type === "api" && typeof value.key === "string") {
    return { type: "api_key", key: value.key, env: structuredClone(object(value.metadata).env) };
  }
}

function own(id: string) {
  const target = selected.getStore();
  if (!target?.seat || target.id !== id) throw new Refusal("account_changed");
  return target.seat;
}
async function read(id: string) {
  const target = selected.getStore();
  if (!target?.seat || target.id !== id) return;
  return credential(target.seat.read());
}
export const credentials = {
  read,
  async delete(id: string) { await own(id).remove(); },
  async modify(id: string, decide: (c: ObjectMap) => Promise<ObjectMap | undefined>) {
    let result: ObjectMap | undefined;
    await own(id).modify(async prior => {
      const was = credential(prior);
      if (!was) throw new Refusal("account_changed");
      const next = await decide(was);
      result = next ?? was;
      if (next === undefined) return;
      if (next.type === "api_key" && prior.type === "api" && text(next.key)) {
        return { ...prior, key: next.key, ...(next.env ? { metadata: { ...object(prior.metadata), env: next.env } } : {}) };
      }
      if (next.type !== "oauth" || prior.type !== "oauth") throw new Refusal("invalid_request");
      return { ...prior, ...next, type: "oauth" };
    });
    return result;
  },
  async list() {
    const target = selected.getStore();
    const row = target && await read(target.id);
    return row ? [{ providerId: target!.id, type: row.type }] : [];
  },
};

function advertised(id: string, m: Model, ai: Thinking) {
  const image = m.input?.includes("image") ?? false;
  let levels = ["low", "medium", "high"];
  if (m.reasoning) {
    try { levels = ai.getSupportedThinkingLevels?.(m).filter(x => x !== "off") ?? levels; } catch { /* older Pi */ }
  }
  const media = { text: true, image: false, audio: false, video: false, pdf: false };
  return { id: m.id, providerID: id, name: m.name ?? m.id, api: { id: m.id, npm: "@ai-sdk/anthropic", url: "" },
    status: "active", headers: {}, options: {}, release_date: "",
    cost: { input: m.cost?.input ?? 0, output: m.cost?.output ?? 0, cache: { read: m.cost?.cacheRead ?? 0, write: m.cost?.cacheWrite ?? 0 } },
    limit: { context: m.contextWindow ?? 0, output: m.maxTokens ?? 0 },
    capabilities: { temperature: true, reasoning: !!m.reasoning, attachment: image, toolcall: true,
      input: { ...media, image }, output: media, interleaved: false },
    variants: m.reasoning ? Object.fromEntries(levels.map(level => [level, {}])) : {} };
}

type Provider = { id: string; runtime: Runtime; ai: Thinking; session: () => Promise<void> };
type Seat = NonNullable<ReturnType<typeof piSeat>>;
type Lists = Map<string, { revision: string; models: Map<string, Model> }>;
const listing = new WeakMap<Runtime, Promise<void>>();

// Pi refresh and the two registry reads are one operation. Other seats on
// the runtime cannot replace its registered models in between them.
async function serialized<T>(runtime: Runtime, work: () => Promise<T>) {
  const prior = listing.get(runtime), done = Promise.withResolvers<void>();
  listing.set(runtime, done.promise);
  try { await prior; return await work(); }
  finally {
    if (listing.get(runtime) === done.promise) listing.delete(runtime);
    done.resolve();
  }
}

function cached(lists: Lists, seat?: Seat) {
  const prior = seat && lists.get(seat.key);
  return prior && prior.revision === seat.revision() ? prior.models : undefined;
}

async function inventory({ id, runtime, session }: Provider, lists: Lists, auth: unknown, seat?: Seat) {
  return serialized(runtime, async () => {
    seat?.signal?.throwIfAborted();
    if (seat) seat.read();
    if (auth) await session();
    const refresh = auth && runtime.getProvider(id)?.refreshModels;
    const fallback = () => ({ models: cached(lists, seat) ?? new Map<string, Model>(), fellBack: true });
    if (refresh && (await runtime.refresh({ providers: [id], allowNetwork: true })).errors?.has(id)) return fallback();
    let available: Model[] = [];
    if (auth) {
      try { available = await runtime.getAvailable(id) ?? []; }
      catch { if (refresh) return fallback(); }
    }
    const list = refresh || available.length ? available : runtime.getModels(id) ?? [];
    const models = new Map(list.filter(m => !m.type || m.type === "chat").map(m => [m.id, { ...m }]));
    seat?.signal?.throwIfAborted();
    if (seat && refresh) {
      if (lists.size >= 1000 && !lists.has(seat.key)) lists.delete(lists.keys().next().value!);
      lists.set(seat.key, { revision: seat.revision(), models });
    }
    return { models, fellBack: false };
  });
}

async function models(p: Provider, lists: Lists, auth: unknown, seat?: Seat) {
  const { models, fellBack } = await inventory(p, lists, auth, seat);
  const rows = Object.fromEntries(Array.from(models, ([id, m]) => [id, advertised(p.id, m, p.ai)]));
  if (fellBack) Object.defineProperty(rows, Symbol.for("magpie.fellBack"), { value: true });
  return rows;
}

async function request(p: Provider, lists: Lists, binding: string, init: RequestInit) {
  const { id, runtime, ai } = p;
  const signal = init.signal ?? new AbortController().signal;
  let body: ObjectMap;
  try { body = object(JSON.parse(text(init.body))); } catch { return failure(400); }
  const seat = selected.getStore()?.seat;
  const name = text(body.model);
  const model = seat && runtime.getProvider(id)?.refreshModels
    ? (cached(lists, seat) ?? (await inventory(p, lists, seat.read(), seat)).models).get(name)
    : runtime.getModel(id, name);
  if (!model) return failure(404);
  const past = history(binding, model);
  const out = { model: model.id, stream: body.stream !== false, signal, past, vendor: undefined as Vendor | undefined, release: seat?.close };
  let context: ObjectMap;
  try { context = await contextOf(body, model, past, signal); }
  catch (error) { return failure(400, undefined, error instanceof ImageInputError ? error.message : undefined); }
  signal.throwIfAborted();
  const options = { ...optionsOf(body, model, ai), signal, onResponse: (r: Vendor) => { out.vendor = r; } };
  // Pulling later events runs on the IPC reader's async chain. Re-enter
  // the selected scope for lazy runtimes as well as eager ones.
  const resume = AsyncLocalStorage.snapshot();
  const stream = async function* () { yield* runtime.streamSimple(model!, context, options); }();
  return answer({ [Symbol.asyncIterator]: () => ({
    next: () => resume(() => stream.next()),
    return: () => resume(() => stream.return(undefined)),
  }) }, out);
}

export const piLogin = Symbol("Pi OAuth");
export function hooks(provider: Provider): Hooks {
  const { id, runtime } = provider;
  const lists: Lists = new Map();
  const current = () => runtime.getProvider(id);
  const oauth = () => current()?.auth?.oauth;
  return {
    config(config) {
      const providers = config.provider ??= {};
      if (!Array.isArray(providers) && typeof providers === "object") {
        const row = object(providers[id]);
        providers[id] = { ...row, name: text(row.name, current()?.name ?? id) };
      }
    },
    auth: {
      provider: id, [piLogin]: oauth,
      get methods() {
        const login = oauth();
        const methods = [];
        if (login) methods.push({ type: "oauth", label: login.loginLabel ?? `Sign in with ${login.name ?? current()?.name ?? id}` });
        if (current()?.auth?.apiKey || !login) methods.push({ type: "api", label: "API key" });
        return methods;
      },
      refresh: async stored => oauth()?.refresh?.({ ...stored, type: "oauth" }),
      async loader() {
        const binding = crypto.randomUUID();
        // Internal placeholder only. The adapter never sends to this URL.
        return { apiKey: "pi", baseURL: "http://pi.localhost/v1",
          fetch: (_, init) => {
            const seat = piSeat(id);
            if (!seat) throw new Refusal("account_changed");
            return selected.run({ id, seat }, () => request(provider, lists, binding, init));
          } };
      },
    },
    provider: { id, models: (_, { auth }) => {
      const seat = piSeat(id);
      return selected.run({ id, seat }, () => models(provider, lists, auth, seat)).finally(() => seat?.close());
    } },
  };
}
