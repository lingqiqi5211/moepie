import { account, type Accounts } from "./accounts.ts";
import { changeAuth } from "./auth.ts";
import type { Refresh } from "./refresh.ts";
import type { OAuth, piLogin } from "./pi-provider.ts";
import type { Info } from "./models.ts";
import { send } from "./pipes.ts";
import { switches, type ObjectMap } from "./projection.ts";
import type { Config, ProviderOptions } from "./wire.ts";

export type Options = {
  baseURL?: string; apiKey?: string; headers?: Record<string,string>;
  fetch?: (url: string, init: RequestInit) => Promise<Response>;
};
export type Hooks = {
  "chat.headers"?: (input: ObjectMap, output: { headers: Record<string,string> }) => unknown;
  config?: (config: Config) => unknown;
  provider?: { id: string; models?: (info: ObjectMap, scope: { auth?: unknown }) => Promise<unknown> };
  auth?: Refresh & {
    [piLogin]?: () => OAuth | undefined;
    provider?: string; options?: unknown;
    usage?: (get: () => Promise<unknown>, info: ObjectMap) => Promise<unknown>;
    checkin?: (get: () => Promise<unknown>, info: ObjectMap) => Promise<unknown>;
    single?: boolean; icon?: unknown; maxConcurrency?: unknown; maxAccounts?: unknown;
    same?: (a: ObjectMap, b: ObjectMap) => unknown;
    methods?: { type: string; keyless?: boolean; authorize?: (...args: unknown[]) => unknown;
      ask?: (inputs: Record<string,string>) => unknown; prompts?: ObjectMap[] }[];
    loader?: (get: () => Promise<unknown>, info: unknown) => Promise<Options>;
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
  readonly plugins: { spec: string; hooks: Hooks }[] = [];
  readonly owners = new Map<string, { spec: string; index?: number; hooks: Hooks; manifest?: ObjectMap }>();
  accounts?: Accounts;
  readonly publicSeats = new Map<string, import("./public.ts").PublicSeat>();
  readonly infos = new Map<string, { binding: string; info: Info }>();
  listing = 0;
  readonly loaders = new Map<string, { binding: string; route: string; options: Options }>();
  constructor(public switches: ProviderOptions) {}

  values(provider: string) {
    const own = this.switches[provider];
    const out: Record<string, boolean> = Object.create(null);
    for (const o of switches(this.owners.get(provider)?.hooks.auth?.options)) {
      out[o.key] = own?.[o.key] ?? o.default;
    }
    return out;
  }

  input(directory: string, index: number) {
    const log = async (opts?: Args) => {
      const b = opts?.body ?? opts ?? {};
      console.info(b.message ?? "");
      return { data: true };
    };
    const change = (id: string, body?: object) => {
      if (!this.accounts) return changeAuth(index, id, body);
      const owner = this.owners.get(id.split("#")[0]!)?.index;
      return this.accounts.change(id, body, undefined, owner === index ? index : undefined);
    };
    const client = wrap({
      auth: {
        set: async (opts?: Args) => {
          const id = opts?.path?.id ?? opts?.id ?? opts?.providerID;
          const body = opts?.body ?? opts?.auth;
          if (typeof id === "string" && body && typeof body === "object") await change(id, body);
          return { data: true };
        },
        remove: async (opts?: Args) => {
          const id = opts?.path?.id ?? opts?.id;
          if (typeof id === "string") await change(id);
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
      magpie: { account, load: reportLoad, options: (id: string) => this.values(id), option: (id: string, key: string) => this.values(id)[key] === true },
    };
  }
}
