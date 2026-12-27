import { changeAuth } from "./auth.ts";
import { send } from "./pipes.ts";
import type { Config, ProviderOptions } from "./wire.ts";

export type Hooks = {
  config?: (config: Config) => unknown;
  auth?: {
    provider?: string; options?: { key: string; label: string; default?: boolean }[];
    methods?: { type: string; keyless?: boolean; authorize?: (...args: unknown[]) => unknown }[];
    loader?: (get: () => Promise<unknown>, info: unknown) => Promise<{
      baseURL?: string; headers?: Record<string,string>; fetch?: (url: string, init: RequestInit) => Promise<Response>;
    }>;
  };
};

function reportLoad(provider: string, loads: Record<string, unknown>, opts?: { account?: string }) {
  if (!provider || typeof provider !== "string" || provider.length > 200) throw new TypeError("Invalid provider");
  if (!loads || typeof loads !== "object" || Array.isArray(loads)) throw new TypeError("Invalid loads");
  if (opts != null && (typeof opts !== "object" || Array.isArray(opts))) throw new TypeError("Invalid load options");
  const account = opts?.account ?? "";
  if (account !== "" && (typeof account !== "string" || account.length > 260 || account.split("#")[0] !== provider)) {
    throw new TypeError("Invalid load account");
  }
  const out: Record<string, number> = Object.create(null);
  let n = 0;
  for (const [id, v] of Object.entries(loads)) {
    if (n === 1000) break;
    if (!id || id.length > 200) continue;
    if (v === null) out[id] = -1;
    else if (typeof v === "number" && Number.isFinite(v)) out[id] = Math.min(10000, Math.max(0, v));
    else continue;
    n++;
  }
  if (n) void send({ v: "1", type: "load", provider, ...(account ? { account } : {}), loads: out });
  return n;
}

type Args = { message?: string; path?: { id?: string }; id?: string; providerID?: string; body?: Record<string, unknown>; auth?: object };
function wrap(obj: object): object {
  return new Proxy(obj, {
    get(target, key) {
      if (key === "then") return undefined;
      if (!(key in target)) return wrap(async () => ({ data: undefined }));
      const value = Reflect.get(target, key);
      return value && typeof value === "object" ? wrap(value) : value;
    },
  });
}

export class Context {
  config: Config = { provider: {} };
  readonly owners = new Map<string, { spec: string; hooks: Hooks }>();
  constructor(public switches: ProviderOptions) {}

  values(provider: string) {
    const own = this.switches[provider];
    const out: Record<string, boolean> = {};
    const options = this.owners.get(provider)?.hooks.auth?.options;
    if (!Array.isArray(options)) return out;
    for (const o of options) {
      if (Object.keys(out).length === 16) break;
      if (!o || typeof o.key !== "string" || !/^[a-z0-9_-]{1,40}$/.test(o.key) || Object.hasOwn(out, o.key)) continue;
      if (typeof o.label !== "string" || !o.label.trim()) continue;
      out[o.key] = own?.[o.key] ?? (o.default === true);
    }
    return out;
  }

  input(directory: string) {
    const log = async (opts?: Args) => {
      const b = opts?.body ?? opts ?? {};
      console.info(b.message ?? "");
      return { data: true };
    };
    const client = wrap({
      auth: {
        set: async (opts?: Args) => {
          const id = opts?.path?.id ?? opts?.id ?? opts?.providerID;
          const body = opts?.body ?? opts?.auth;
          if (typeof id === "string" && body && typeof body === "object") changeAuth(id, body);
          return { data: true };
        },
        remove: async (opts?: Args) => {
          const id = opts?.path?.id ?? opts?.id;
          if (typeof id === "string") changeAuth(id);
          return { data: true };
        },
      },
      config: { get: async () => ({ data: this.config }) },
      tui: { showToast: log }, app: { log },
    });
    return {
      client, directory, worktree: directory, experimental_workspace: { register() {} },
      project: { id: "magpie", worktree: directory, vcs: undefined, time: { created: Date.now() } },
      serverUrl: new URL("http://127.0.0.1:4096"), $: Bun.$,
      magpie: { load: reportLoad, options: (id: string) => this.values(id), option: (id: string, key: string) => this.values(id)[key] === true },
    };
  }
}
