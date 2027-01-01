import { existsSync, readFileSync, statSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { authCall } from "./auth-commit.ts";
import { Context, type Hooks } from "./context.ts";
import { publicOnly, readAuth } from "./auth.ts";
import { slots } from "./accounts.ts";
import { permitsPackage } from "./seat.ts";
import { confidential, send } from "./pipes.ts";
import { object } from "./projection.ts";
import { checkPiEntry, inspectPi, loadPi } from "./pi-loader.ts";
import type { Init, Outcome, Phase, Plugin } from "./wire.ts";

function declarations({ target }: Plugin) {
  try {
    const dir = statSync(target).isDirectory() ? target : dirname(target);
    const pkg = JSON.parse(readFileSync(resolve(dir, "package.json"), "utf8"));
    const { icon, maxConcurrency, maxAccounts } = object(pkg.magpie);
    return { icon, maxConcurrency, maxAccounts };
  } catch { return {}; }
}

function entries(target: string) {
  if (!statSync(target).isDirectory()) return [target];
  const files = new Set<string>();
  const add = (x: unknown) => {
    if (typeof x === "string" && x.trim()) files.add(resolve(target, x.trim()));
  };
  const pick = (x: string | { import?: string; default?: string }) => typeof x === "string" ? x : x?.import ?? x?.default;
  const file = resolve(target, "package.json");
  if (existsSync(file)) {
    const pkg = JSON.parse(readFileSync(file, "utf8"));
    add(pick(pkg.exports?.["./server"]));
    add(pkg.main);
    add(pick(pkg.exports?.["."]));
    add(pkg.exports);
  }
  for (const name of ["index.ts", "index.tsx", "index.js", "index.mjs", "index.cjs"]) {
    if (existsSync(resolve(target, name))) add(name);
  }
  if (!files.size) throw new Error("No plugin entry in package.json or index file");
  return files;
}

type Factory = (input: ReturnType<Context["input"]>, options: Plugin["options"]) => Promise<Hooks>;
function servers(mod: Record<string, unknown>): Factory[] {
  const d = mod.default;
  if (d && typeof d === "object" && ("server" in d || "id" in d || "tui" in d)) {
    return "server" in d && typeof d.server === "function" ? [d.server as Factory] : [];
  }
  const out: Factory[] = [];
  for (const v of new Set(Object.values(mod))) {
    const fn = v && typeof v === "object" && "server" in v ? v.server : v;
    if (typeof fn === "function") out.push(fn as Factory);
  }
  return out;
}

async function load(plugin: Plugin, input: ReturnType<Context["input"]>) {
  const pi = inspectPi(plugin.target);
  if (pi.incompatible) return { incompatible: pi.incompatible };
  if (pi.pi) return confidential(() => loadPi(plugin.target, input.directory));
  for (const file of entries(plugin.target)) {
    const incompatible = file === plugin.target ? undefined : checkPiEntry(file);
    if (incompatible) return { incompatible };
    const functions = servers(await import(pathToFileURL(file).href));
    if (!functions.length) continue;
    const hooks: Hooks[] = [];
    for (const fn of functions) hooks.push((await fn(input, plugin.options)) ?? {});
    return { hooks };
  }
  throw new Error("Exports no OpenCode plugin function");
}

// Keep this in sync with the Rust owner check for late saves. Only a local
// path or another community package can displace a community owner by order.
function replacesOwner(current: string, next: string, preferred: string | undefined) {
  if (next === preferred) return true;
  if (current === preferred) return false;
  const community = "@magpie-community/";
  return !current.startsWith(community) || next.startsWith(community)
    || /^(file:\/\/|[./\\]|[A-Za-z]:[\\/])/.test(next);
}

export class Loader {
  readonly context: Context;
  private pending = new Map<number, { phase: Phase; expire: () => void }>();
  constructor(readonly id: number, readonly init: Init) {
    this.context = new Context(init.providerOptions);
  }

  expire(index: number, phase: Phase) {
    const step = this.pending.get(index);
    if (step?.phase === phase) step.expire();
  }

  private async step<T>(index: number, phase: Phase, run: () => Promise<T>) {
    const frame = { v: "1", id: this.id, type: "progress", phase, index } as const;
    const expired = Promise.withResolvers<never>();
    const controller = new AbortController();
    this.pending.set(index, { phase, expire: () => {
      expired.reject(new Error(`${phase} timed out`));
      controller.abort();
    } });
    try {
      const started = send({ ...frame, done: false }).then(() => {
        controller.signal.throwIfAborted();
        return authCall({ id: this.id, index, signal: controller.signal }, run);
      });
      return await Promise.race([expired.promise, started]);
    } finally {
      controller.abort();
      this.pending.delete(index);
      await send({ ...frame, done: true });
    }
  }

  async start() {
    const { plugins, directory, serial, prefer } = this.init;
    const outcomes: Outcome[] = plugins.map(({ spec }) => ({ spec, provides: [], ok: true, reason: null }));
    const hooks: Hooks[][] = [];
    const failure = (index: number, e: unknown) => {
      const outcome = outcomes[index]!;
      outcome.ok = false;
      outcome.reason = (e instanceof Error ? e.message : String(e)).slice(0, 32769) || "Plugin failed";
      outcome.provides = [];
    };
    const one = async (plugin: Plugin, i: number) => {
      try {
        const result = await this.step(i, "import", () => load(plugin, this.context.input(directory, i)));
        if (result.incompatible) {
          const outcome = outcomes[i]!;
          outcome.ok = false;
          outcome.reason = result.incompatible.reason;
          outcome.piIncompatibility = result.incompatible.release;
        } else {
          hooks[i] = result.hooks;
        }
      } catch (e) { failure(i, e); }
    };
    if (serial) {
      for (const [i, plugin] of plugins.entries()) await one(plugin, i);
    } else await Promise.all(plugins.map(one));
    const manifests = plugins.map(declarations);
    const select = () => {
      let stored: Record<string, unknown> = {};
      if (!publicOnly) {
        try { stored = readAuth(); } catch { /* credential operations will report damaged storage */ }
      }
      this.context.plugins.length = 0;
      this.context.owners.clear();
      for (const [i, outcome] of outcomes.entries()) {
        // Rust resolves the owner from this same set of eligible claims. A
        // failed config hook can trigger another selection with different claims.
        outcome.provides = [];
        if (!outcome.ok) continue;
        for (const h of hooks[i]!) {
          this.context.plugins.push({ spec: outcome.spec, hooks: h });
          const id = h.auth?.provider;
          if (typeof id !== "string" || !id) continue;
          if (slots(stored, id).some(key => !permitsPackage(stored[key], outcome.spec))) continue;
          if (!outcome.provides.includes(id)) outcome.provides.push(id);
          const current = this.context.owners.get(id);
          if (!current || replacesOwner(current.spec, outcome.spec, prefer[id])) {
            this.context.owners.set(id, { spec: outcome.spec, index: i, hooks: h, manifest: manifests[i]! });
          }
        }
      }
    };
    select();
    this.context.config = { provider: {}, ...this.init.config };
    for (const [i, group] of hooks.entries()) {
      for (const h of group ?? []) {
        if (typeof h.config !== "function") continue;
        try { await this.step(i, "config", async () => h.config!(this.context.config)); }
        catch (e) { failure(i, e); select(); break; }
      }
    }
    return outcomes;
  }
}
