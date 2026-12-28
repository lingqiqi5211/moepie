import type { Context } from "./context.ts";
import { object, positive, strings, text, type ObjectMap } from "./projection.ts";
import type { SignIn } from "./wire.ts";

const kinds = ["text", "image", "audio", "video", "pdf"];
function modalities(value: unknown) {
  const ids = Array.isArray(value) ? strings(value) : ["text"];
  return Object.fromEntries(kinds.map(k => [k, ids.includes(k)]));
}
function cost(value: unknown) {
  const c = object(value), cache = object(c.cache);
  return { input: positive(c.input), output: positive(c.output), cache: {
    read: positive(c.cache_read ?? cache.read), write: positive(c.cache_write ?? cache.write),
  } };
}
function source(id: string, entry: ObjectMap, key: string, m: ObjectMap, prior?: ObjectMap) {
  const p = object(m.provider), api = object(prior?.api), modes = object(m.modalities);
  const capabilities = { ...object(prior?.capabilities) };
  if (!prior) {
    capabilities.temperature = m.temperature === true;
    capabilities.attachment = m.attachment === true;
    capabilities.reasoning = m.reasoning === true;
    capabilities.toolcall = m.tool_call !== false;
    capabilities.input = { ...modalities(modes.input), text: true };
    capabilities.output = modalities(modes.output);
    capabilities.interleaved = m.interleaved ?? false;
  } else {
    for (const field of ["attachment", "reasoning"]) if (m[field] !== undefined) capabilities[field] = m[field];
    if (m.tool_call !== undefined) capabilities.toolcall = m.tool_call;
    for (const field of ["input", "output"]) if (modes[field]) capabilities[field] = modalities(modes[field]);
  }
  return { ...prior, id: key, providerID: id, name: m.name ?? prior?.name ?? key,
    family: m.family ?? prior?.family, status: m.status ?? prior?.status ?? "active",
    api: { id: m.id ?? api.id ?? key, url: p.api ?? entry.api ?? api.url ?? "",
      npm: p.npm ?? entry.npm ?? api.npm ?? "@ai-sdk/openai-compatible" },
    headers: { ...object(prior?.headers), ...object(m.headers) }, options: { ...object(prior?.options), ...object(m.options) },
    cost: cost(m.cost ?? prior?.cost), limit: { context: 0, output: 0, ...object(prior?.limit), ...object(m.limit) },
    temperature: m.temperature ?? prior?.temperature, capabilities, release_date: m.release_date ?? prior?.release_date ?? "",
    variants: m.variants ?? prior?.variants ?? {}, decides: m.decides ?? prior?.decides, searches: m.searches ?? prior?.searches,
    serviceTiers: m.serviceTiers ?? prior?.serviceTiers };
}

export function configured(context: Context, id: string, metadata: ObjectMap) {
  const md = object(metadata[id]);
  const cfg = object(object(context.config.provider)[id]);
  const models: Record<string, ObjectMap> = Object.create(null);
  for (const raw of Object.values(object(md.models))) {
    const m = object(raw), key = text(m.id);
    if (key) models[key] = source(id, md, key, m);
  }
  const disabled = new Set<string>();
  for (const [key, raw] of Object.entries(object(cfg.models))) {
    const m = object(raw);
    if (m.disabled) disabled.add(key);
    const prior = models[text(m.id, key)] ?? { api: { url: md.api, npm: md.npm },
      capabilities: { temperature: true, toolcall: true, input: { text: true }, output: { text: true } } };
    models[key] = source(id, cfg, key, m, prior);
  }
  const info = { id, name: text(cfg.name ?? md.name, id), source: Object.hasOwn(metadata, id) ? "api" : "config",
    env: strings(cfg.env ?? md.env), options: object(cfg.options), npm: text(cfg.npm ?? md.npm), api: text(cfg.api ?? md.api),
    decide: cfg.decide === true, searches: cfg.searches === true, models };
  return { info, disabled };
}
export type Info = ReturnType<typeof configured>["info"];

export async function list(context: Context, id: string, metadata: ObjectMap, auth: unknown, signal: AbortSignal) {
  const { info, disabled } = configured(context, id, metadata);
  const owner = context.owners.get(id)?.spec;
  const excluded = new Set(context.plugins.filter(p => p.spec !== owner && p.hooks.auth?.provider === id).map(p => p.spec));
  let fellBack = false;
  const signIn: SignIn[] = [];
  for (const { spec, hooks } of context.plugins) {
    const ph = hooks.provider;
    if (!ph?.models || ph.id !== id || excluded.has(spec)) continue;
    signal.throwIfAborted();
    const controller = Promise.withResolvers<never>();
    const cancel = () => controller.reject(new Error("List cancelled"));
    signal.addEventListener("abort", cancel, { once: true });
    try {
      const given = JSON.parse(JSON.stringify(info));
      const next = await Promise.race([controller.promise, ph.models(given, { auth: structuredClone(auth) })]);
      const rows = object(next);
      fellBack = Reflect.get(rows, Symbol.for("magpie.fellBack")) === true;
      info.models = Object.fromEntries(Object.entries(rows).map(([key, m]) => [key, { ...object(m), id: key, providerID: id }]));
    } catch (error) {
      const said = object(error).signIn;
      if (said === "expired" || said === "kept" || said === "renewed") signIn.push(said);
      fellBack = true;
    } finally { signal.removeEventListener("abort", cancel); }
    if (signal.aborted) break;
  }
  for (const key of disabled) delete info.models[key];
  return { info, fellBack, signIn };
}

function rate(value: unknown) {
  return positive(typeof value === "string" ? Number(value.trim().replace(/^[x×]\s*|\s*[x×]$/gi, "")) : value);
}
function tiers(value: unknown) {
  const result = new Set<string>();
  if (Array.isArray(value)) for (const tier of value) {
    const key = text(typeof tier === "string" ? tier : object(tier).id).trim();
    if (key) result.add(key);
  }
  return [...result];
}
function declared(value: ObjectMap) {
  return kinds.some(k => typeof value[k] === "boolean") ? Object.keys(value).filter(k => value[k] === true) : null;
}
function count(value: unknown) { return Math.min(0xffffffff, Math.floor(positive(value))); }
export function endpoint(value: unknown) {
  if (!value) return "";
  try {
    const url = new URL(text(value));
    if (!/^https?:$/.test(url.protocol) || url.username || url.password || url.search || url.hash) return "";
    return text(value);
  } catch { return ""; }
}
export function project(info: Info) {
  return Object.values(info.models).filter(m => m.status !== "deprecated").map(m => {
    const api = object(m.api), limit = object(m.limit), caps = object(m.capabilities);
    const input = object(caps.input), output = object(caps.output);
    const id = text(m.id);
    return {
      id, name: text(m.name, id), npm: text(api.npm, info.npm), url: endpoint(api.url), apiId: text(api.id, id),
      context: count(limit.context), input: count(limit.input), output: count(limit.output), reasoning: !!caps.reasoning,
      image: typeof input.image === "boolean" ? input.image : null, inputs: declared(input), outputs: declared(output),
      temperature: typeof m.temperature === "boolean" ? m.temperature : null, released: text(m.release_date),
      cost: m.cost ? cost(m.cost) : null, variants: Object.keys(object(m.variants)), free: m.free === true,
      rate: rate(m.rate), rateWas: rate(m.rateWas), fast: m.fast === true, serviceTiers: tiers(m.serviceTiers),
      decides: m.decides === true, searches: m.searches === true,
    };
  });
}
