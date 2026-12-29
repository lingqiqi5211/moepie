import { existsSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, statSync } from "node:fs";
import { dirname, join, relative, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { ui } from "./pi-ui.ts";
import type { Thinking } from "./pi-input.ts";
import { credentials, hooks, type Runtime } from "./pi-provider.ts";
import { object, strings, text, type ObjectMap } from "./projection.ts";
import type { PiIncompatibility } from "./wire.ts";

const agent = "@earendil-works/pi-coding-agent";
const legacy = "@mariozechner/pi-coding-agent";

// These release manifests and credential operations were verified upstream.
// Discovery imports entries and runs their initialization before our hooks.
const badReleases = new Map<PiIncompatibility, { entries: string[]; capability: string }>([
  ["pi-zcode@0.1.4", { entries: ["src/index.ts", "index.ts"], capability: "requires a shared Pi auth.json" }],
  ["@rahularya01/pi-cursor@1.4.39", { entries: ["dist/index.js", "src/index.ts"], capability: "uses shared Pi auth.json and system credentials" }],
]);
type Incompatibility = { release: PiIncompatibility; reason: string };
function checkPackage(pkg: ObjectMap, entry?: string, directory = false): Incompatibility | undefined {
  for (const [release, known] of badReleases) {
    if (release === `${text(pkg.name)}@${text(pkg.version)}` &&
        (!entry || known.entries.some(path => path === entry || (directory && path.startsWith(`${entry}/`))))) {
      return { release, reason: `${release} ${known.capability}. This host cannot isolate its accounts. Saved sign-ins were kept.` };
    }
  }
}

export function checkPiEntry(target: string): Incompatibility | undefined {
  let file = resolve(target);
  try { file = realpathSync(file); } catch { /* Let the loader resolve missing or extensionless paths. */ }
  const directory = statSync(file, { throwIfNoEntry: false })?.isDirectory() ?? false;
  for (let dir = directory ? file : dirname(file); ; dir = dirname(dir)) {
    const manifest = join(dir, "package.json");
    if (existsSync(manifest)) {
      let pkg: ObjectMap;
      try { pkg = object(JSON.parse(readFileSync(manifest, "utf8"))); }
      catch { return; } // A loose script does not need a package manifest.
      const entry = relative(dir, file).replaceAll("\\", "/");
      return checkPackage(pkg, process.platform === "win32" ? entry.toLowerCase() : entry, directory);
    }
    if (dir === dirname(dir)) return;
  }
}

export function inspectPi(target: string): { pi: boolean; incompatible?: Incompatibility } {
  const stat = statSync(target, { throwIfNoEntry: false });
  if (!stat) return { pi: false };
  if (!stat.isDirectory()) {
    const incompatible = checkPiEntry(target);
    if (incompatible) return { pi: false, incompatible };
    return { pi: /\.[cm]?[jt]sx?$/.test(target) &&
      /["']@(?:earendil-works|mariozechner)\/pi-coding-agent["']/.test(readFileSync(target, "utf8")) };
  }
  const file = join(target, "package.json");
  if (!existsSync(file)) {
    return { pi: existsSync(join(target, "extensions")) && !["index.js", "index.ts"].some(x => existsSync(join(target, x))) };
  }
  const pkg = object(JSON.parse(readFileSync(file, "utf8")));
  const incompatible = checkPackage(pkg);
  if (incompatible) return { pi: false, incompatible };
  const deps = { ...object(pkg.peerDependencies), ...object(pkg.dependencies) };
  return { pi: !!(pkg.pi && typeof pkg.pi === "object") || strings(pkg.keywords).includes("pi-package") || agent in deps || legacy in deps };
}

type Discovered = {
  extensions?: unknown[];
  runtime?: {
    pendingProviderRegistrations?: { name: string; config: unknown }[];
    pendingNativeProviderRegistrations?: { provider: { id: string } }[];
  };
};
type Runner = {
  bindCore(core: ObjectMap, context: ObjectMap, providers: ObjectMap): void;
  onError(handler: () => void): void;
  emit(event: ObjectMap): Promise<unknown>;
  getUIContext?(): ObjectMap;
  setUIContext?(ui: ObjectMap, mode: string): void;
};
type Pi = {
  ModelRuntime: { create(options: ObjectMap): Promise<Runtime> };
  discoverAndLoadExtensions(paths: string[], cwd: string, agentDir: string, bus: unknown): Promise<Discovered>;
  createEventBus(): unknown;
  ExtensionRunner?: new (extensions: unknown[], runtime: unknown, cwd: string, session: unknown, registry: unknown) => Runner;
  ModelRegistry?: new (runtime: Runtime) => unknown;
  SessionManager?: { inMemory(cwd: string): unknown };
  DefaultPackageManager?: new (options: ObjectMap) => {
    resolveExtensionSources(paths: string[], options: ObjectMap): Promise<{ extensions: { path: string; enabled: boolean }[] }>;
  };
  SettingsManager?: { inMemory(): unknown };
};

async function paths(pi: Pi, target: string, cwd: string) {
  if (statSync(target).isDirectory() && pi.DefaultPackageManager && pi.SettingsManager?.inMemory) {
    const pm = new pi.DefaultPackageManager({ cwd, agentDir: cwd, settingsManager: pi.SettingsManager.inMemory() });
    const sources = await pm.resolveExtensionSources([resolve(target)], { temporary: true });
    const paths = sources.extensions.filter(e => e.enabled).map(e => e.path);
    if (paths.length) return paths;
  }
  return [target];
}

function bind(pi: Pi, found: Discovered, runtime: Runtime, cwd: string) {
  const registry = found.runtime;
  if (!pi.ExtensionRunner || !pi.ModelRegistry || !pi.SessionManager?.inMemory || !registry) {
    for (const item of registry?.pendingProviderRegistrations ?? []) runtime.registerProvider(item.name, item.config);
    for (const item of registry?.pendingNativeProviderRegistrations ?? []) runtime.registerNativeProvider(item.provider);
    return;
  }
  const runner = new pi.ExtensionRunner(found.extensions ?? [], registry, cwd, pi.SessionManager.inMemory(cwd), new pi.ModelRegistry(runtime));
  const empty = () => [], noop = () => undefined;
  runner.bindCore({ sendMessage: noop, sendUserMessage: noop, appendEntry: noop, setSessionName: noop,
    getSessionName: noop, setLabel: noop, getActiveTools: empty, getAllTools: empty, getSettings: () => ({}),
    setActiveTools: noop, refreshTools: noop, getCommands: empty, setModel: async () => false,
    getThinkingLevel: () => "off", setThinkingLevel: noop },
  { getModel: noop, getScopedModels: empty, isIdle: () => true, isProjectTrusted: () => false, getSignal: noop,
    abort: noop, hasPendingMessages: () => false, shutdown: noop, getContextUsage: noop, compact: noop,
    getSystemPrompt: () => "", executeTool: async () => { throw new Error("Tools disabled"); }, getCallableTools: empty },
  { registerProvider: runtime.registerProvider.bind(runtime), registerNativeProvider: runtime.registerNativeProvider.bind(runtime),
    unregisterProvider: runtime.unregisterProvider.bind(runtime), registerVirtualModel: runtime.registerVirtualModel?.bind(runtime),
    unregisterVirtualModel: runtime.unregisterVirtualModel?.bind(runtime) });
  runner.onError(noop);
  runner.setUIContext?.(ui(runner.getUIContext?.() ?? {}), "rpc");
  return runner;
}

function installed(name: string, dirs: string[]) {
  for (const dir of dirs) {
    try { return Bun.resolveSync(name, dir); } catch { /* another local root */ }
  }
  throw new Error("Pi runtime unavailable");
}

const homes = new Map<string, string>();
function agentHome(directory: string) {
  const home = resolve(directory, "pi");
  const current = homes.get(home);
  if (current) return current;
  mkdirSync(home, { recursive: true, mode: 0o700 });
  // Keep legacy mirrors outside the runtime's agent directory, so a direct
  // reader cannot receive the first account while serving a different one.
  const isolated = lstatSync(join(home, "auth.json"), { throwIfNoEntry: false });
  const selected = isolated ? mkdtempSync(join(home, "runtime-")) : home;
  homes.set(home, selected);
  if (isolated) {
    process.once("exit", () => { try { rmSync(selected, { recursive: true, force: true }); } catch { /* host exit */ } });
  }
  return selected;
}

export async function loadPi(target: string, directory: string) {
  const home = agentHome(directory);
  process.env.PI_CODING_AGENT_DIR = home;
  const cwd = join(home, "none");
  const dirs = [statSync(target).isDirectory() ? target : dirname(target), join(directory, "plugins")];
  const entry = installed(agent, dirs);
  const aiEntry = installed("@earendil-works/pi-ai", [dirname(entry), ...dirs]);
  try {
    const pi: Pi = await import(pathToFileURL(entry).href);
    const ai: Thinking = await import(pathToFileURL(aiEntry).href);
    const entries = await paths(pi, target, cwd);
    for (const entry of entries) {
      const incompatible = checkPiEntry(entry);
      if (incompatible) return { incompatible };
    }
    const runtime = await pi.ModelRuntime.create({ credentials, modelsPath: null, allowModelNetwork: false, refreshOnCreate: false });
    const found = await pi.discoverAndLoadExtensions(entries, cwd, cwd, pi.createEventBus());
    const ids = new Set([...(found.runtime?.pendingProviderRegistrations ?? []).map(x => x.name),
      ...(found.runtime?.pendingNativeProviderRegistrations ?? []).map(x => x.provider.id)]);
    if (!ids.size && !found.extensions?.length) throw new Error();
    const runner = bind(pi, found, runtime, cwd);
    await runner?.emit({ type: "session_start", reason: "startup" });
    return { hooks: [...ids].map(id => {
      let started: Promise<void> | undefined;
      const session = () => started ??= Promise.resolve().then(async () => {
        await runner?.emit({ type: "session_start", reason: "new" });
      }).catch(error => {
        started = undefined;
        throw error;
      });
      return hooks({ id, runtime, ai, session });
    }) };
  } catch { throw new Error("Pi extension failed"); }
}
