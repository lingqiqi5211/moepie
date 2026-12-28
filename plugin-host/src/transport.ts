import { Refusal } from "./accounts.ts";
import type { Context, Options } from "./context.ts";
import type { Info } from "./models.ts";
import { object, text } from "./projection.ts";
import type { Fetch } from "./wire.ts";

const anthropic = (npm: string) => npm === "@ai-sdk/anthropic" || npm === "@ai-sdk/google-vertex/anthropic";

function endpoint(base: string, path: string) {
  const root = URL.parse(base);
  if (!root || !/^https?:$/.test(root.protocol) || root.username || root.password || root.hash || root.search) {
    throw new Refusal("unsupported");
  }
  if (/^[a-z]+:\/\//i.test(path)) {
    const absolute = URL.parse(path);
    if (!absolute || absolute.origin !== root.origin || absolute.username || absolute.password || absolute.hash) {
      throw new Refusal("invalid_request");
    }
    return absolute.href;
  }
  if (!path.startsWith("/") || path.startsWith("//") || path.includes("\\") || path.includes("#")) throw new Refusal("invalid_request");
  return new URL(base + (path.startsWith("/v1/") ? path.slice(3) : path)).href;
}

function resolve(info: Info, params: Fetch, options: Options) {
  const model = Object.hasOwn(info.models, params.model) ? info.models[params.model] : undefined;
  const api = object(model?.api);
  const npm = params.sdk?.npm || text(api.npm) || info.npm;
  const id = params.sdk?.apiId || text(api.id) || params.model;
  const url = params.sdk?.url || text(api.url);
  let base = (text(options.baseURL) || url || info.api || params.sdk?.base || "").replace(/\/+$/, "");
  if (options.baseURL && anthropic(npm) && url.replace(/\/+$/, "").endsWith("/v1") && !base.endsWith("/v1")) base += "/v1";
  let path = params.path;
  if (path.startsWith("/v1internal:")) {
    if (!id || /[?#\\]/.test(id) || id.split("/").some(p => p === ".." || p === ".")) throw new Refusal("invalid_request");
    path = `/models/${id}:streamGenerateContent?alt=sse`;
  }
  return { url: endpoint(base, path), model: model ?? { id, providerID: params.provider, api: { id, npm } }, npm, id };
}

function headers(npm: string, key: string, options: Options, params: Fetch) {
  const result = new Headers();
  if (key) {
    if (anthropic(npm)) result.set("x-api-key", key);
    else if (npm === "@ai-sdk/google") result.set("x-goog-api-key", key);
    else result.set("authorization", `Bearer ${key}`);
  }
  for (const [name, value] of Object.entries(options.headers ?? {})) result.set(name, value);
  for (const [name, value] of Object.entries(params.headers)) {
    if (/^(authorization|proxy-authorization|cookie|x-api-key|x-goog-api-key|host|connection|content-length|transfer-encoding|x-magpie-conversation)$/i.test(name)) continue;
    result.set(name, value);
  }
  return result;
}

function payload(bytes?: Uint8Array<ArrayBuffer>) {
  if (!bytes?.length) return;
  try { return new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(bytes); }
  catch { return bytes; }
}

async function load(context: Context, info: Info, params: Fetch, get: () => Promise<unknown>, signal: AbortSignal) {
  const { account, binding = "", provider } = params;
  const route = JSON.stringify([params.proxy, params.global]);
  const key = account || provider;
  const prior = context.loaders.get(key);
  if (prior && prior.binding === binding && prior.route === route) return prior.options;
  const auth = context.owners.get(provider)!.hooks.auth!;
  const switches = context.switches;
  const options = await auth.loader?.(get, JSON.parse(JSON.stringify(info))) ?? {};
  signal.throwIfAborted();
  const stored = object(await get());
  const result = !options.apiKey && stored.type === "api" ? { ...options, apiKey: text(stored.key) } : options;
  if (context.switches === switches && !signal.aborted) context.loaders.set(key, { binding, route, options: result });
  return result;
}

// The gateway has already prepared the native body. In particular Code Assist
// supplies the inner request, avoiding a second decode and copy of large inputs.
export async function fetchWith(context: Context, info: Info, params: Fetch, bytes: Uint8Array<ArrayBuffer> | undefined,
    signal: AbortSignal, get: () => Promise<unknown>) {
  const options = await load(context, info, params, get, signal);
  signal.throwIfAborted();
  const { url, model, npm, id } = resolve(info, params, options);
  const h = headers(npm, text(options.apiKey), options, params);
  const sessionID = params.session;
  for (const { hooks, spec } of context.plugins) {
    const hook = hooks["chat.headers"];
    if (!hook) continue;
    const out = { headers: Object.create(null) as Record<string,string> };
    const owner = spec === context.owners.get(params.provider)?.spec;
    try {
      await hook({ sessionID, agent: "build", model: owner ? model : { id, providerID: params.provider, api: { id, npm } },
        provider: { source: "custom", info: owner ? info : { id: params.provider, name: info.name }, options: owner ? options : {} },
        message: { id: "", sessionID, role: "user", time: { created: Date.now() }, agent: "build",
          model: { providerID: params.provider, modelID: id } } }, out);
    } catch { /* a failed optional header hook doesn't abort the request */ }
    signal.throwIfAborted();
    for (const [k, v] of Object.entries(out.headers)) h.set(k, v);
  }
  await get(); // A replacement during loader or chat.headers invalidates this request.
  signal.throwIfAborted();
  const send = options.fetch ?? fetch;
  return send(url, { method: params.method, headers: h, body: payload(bytes), signal, redirect: "manual" });
}
