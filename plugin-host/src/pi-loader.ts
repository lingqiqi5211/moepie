import { existsSync, mkdirSync, readFileSync, statSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { ui } from "./pi-ui.ts";
import type { Thinking } from "./pi-input.ts";
import { credentials, hooks, type Runtime } from "./pi-provider.ts";
import { object, strings, type ObjectMap } from "./projection.ts";

const agent = "@earendil-works/pi-coding-agent";
const legacy = "@mariozechner/pi-coding-agent";
export function isPi(target: string) {
  const stat = statSync(target, { throwIfNoEntry: false });
  if (!stat) return false;
  if (!stat.isDirectory()) {
    if (!/\.[cm]?[jt]sx?$/.test(target)) return false;
    return /["']@(?:earendil-works|mariozechner)\/pi-coding-agent["']/.test(readFileSync(target, "utf8"));
  }
  const file = join(target, "package.json");
  if (!existsSync(file)) return existsSync(join(target, "extensions")) && !["index.js", "index.ts"].some(x => existsSync(join(target, x)));
  const pkg = object(JSON.parse(readFileSync(file, "utf8")));
  const deps = { ...object(pkg.peerDependencies), ...object(pkg.dependencies) };
  return !!(pkg.pi && typeof pkg.pi === "object") || strings(pkg.keywords).includes("pi-package") || agent in deps || legacy in deps;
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

export async function loadPi(target: string, directory: string) {
  const home = resolve(directory, "pi");
  mkdirSync(home, { recursive: true, mode: 0o700 });
  process.env.PI_CODING_AGENT_DIR = home;
  const cwd = join(home, "none");
  const dirs = [statSync(target).isDirectory() ? target : dirname(target), join(directory, "plugins")];
  const entry = installed(agent, dirs);
  const aiEntry = installed("@earendil-works/pi-ai", [dirname(entry), ...dirs]);
  try {
    const pi: Pi = await import(pathToFileURL(entry).href);
    const ai: Thinking = await import(pathToFileURL(aiEntry).href);
    const runtime = await pi.ModelRuntime.create({ credentials, modelsPath: null, allowModelNetwork: false, refreshOnCreate: false });
    const found = await pi.discoverAndLoadExtensions(await paths(pi, target, cwd), cwd, cwd, pi.createEventBus());
    const ids = new Set([...(found.runtime?.pendingProviderRegistrations ?? []).map(x => x.name),
      ...(found.runtime?.pendingNativeProviderRegistrations ?? []).map(x => x.provider.id)]);
    if (!ids.size && !found.extensions?.length) throw new Error();
    const runner = bind(pi, found, runtime, cwd);
    await runner?.emit({ type: "session_start", reason: "startup" });
    return [...ids].map(id => {
      let started: Promise<void> | undefined;
      const session = () => started ??= Promise.resolve(runner?.emit({ type: "session_start", reason: "new" })).then(() => {});
      return hooks({ id, runtime, ai, session });
    });
  } catch { throw new Error("Pi extension failed"); }
}
