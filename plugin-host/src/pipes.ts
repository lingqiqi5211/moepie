import { AsyncLocalStorage } from "node:async_hooks";
import { mkdirSync } from "node:fs";
import { resolve } from "node:path";
import { format } from "node:util";
import { validGuard } from "./login-revision.ts";
import { authStatuses, type AuthResult, type FromHost, type ToHost } from "./wire.ts";

const stdout = process.stdout.write.bind(process.stdout);
export const frameLimit = 32 << 20;

// Keep one writer. Awaiting the callback before entering a factory also makes
// its progress visible if the very next instruction exits or never returns.
export function send(frame: FromHost): Promise<void> {
  const line = JSON.stringify(frame);
  if (Buffer.byteLength(line) > frameLimit) {
    if (frame.type === "saveAuth") throw new Error("Sign-in change exceeds the pipe limit");
    process.exit(1);
  }
  return new Promise((done) => stdout(line + "\n", (error) => error ? process.exit(1) : done()));
}

type ChildEnvironment = (source: object) => Record<string, unknown>;
function childOptions(environment: ChildEnvironment, value: Record<string, unknown> = {}) {
  const options = { ...value };
  const env = environment((options.env as object) ?? process.env);
  options.env = env;
  if (!options.cwd) {
    const cwd = resolve("plugin-work");
    mkdirSync(cwd, { recursive: true });
    options.cwd = cwd;
    env.PWD = cwd;
  }
  const owns = (v: unknown, fd: number) => v === "inherit" || v === fd || v === (fd ? process.stdout : process.stdin);
  if (Array.isArray(options.stdio)) {
    const streams = [...options.stdio];
    if (owns(streams[0], 0)) streams[0] = "ignore";
    if (owns(streams[1], 1)) streams[1] = 2;
    options.stdio = streams;
  }
  if (owns(options.stdin, 0)) options.stdin = "ignore";
  if (owns(options.stdout, 1)) options.stdout = 2;
  return options;
}

// Match diagnostic() in plugins/pipes.rs, including its extra code point.
// Bytes past this prefix never reach the logger. Queuing them can exhaust
// the shutdown deadline and strand the *next* line in Bun's write buffer.
const diagnosticBytes = (32 << 10) + 4;
function consoleText(text: string) {
  if (text.length <= diagnosticBytes / 3 || Buffer.byteLength(text) <= diagnosticBytes) return text;
  const prefix = Buffer.alloc(diagnosticBytes);
  return text.replace(/[^\n]+/g, line => {
    if (Buffer.byteLength(line) <= diagnosticBytes) return line;
    const written = prefix.write(line); // Only complete UTF-8 characters fit.
    return prefix.toString("utf8", 0, written);
  });
}

// On Windows Bun.write can block synchronously for short strings and
// buffers when the pipe is full. Blob writes stay asynchronous even for
// small messages, so the shutdown frame and timer can still run.
let queued = Promise.resolve();
function writeLog(line: string) {
  if (process.platform === "win32") {
    queued = queued.then(async () => { await Bun.write(Bun.stderr, new Blob([line])); }).catch(() => {});
  } else {
    process.stderr.write(line);
  }
}

// Bun can acknowledge an empty write before earlier writes reach the pipe.
// An empty line queues behind them and the Rust reader discards it. Never
// depend on a reader being present during shutdown (including stdin EOF).
export function drainLogs(): Promise<void> {
  return new Promise((resolve) => {
    const timer = setTimeout(resolve, 1000);
    const done = () => {
      clearTimeout(timer);
      resolve();
    };
    if (process.platform === "win32") void queued.then(done);
    else process.stderr.write("\n", done);
  });
}

// Fixed categories only. Plugin-controlled data is never logged from a private hook.
export function lateDiagnostic(saved: boolean) {
  writeLog(saved ? "plugin_auth_late_saved\n" : "plugin_auth_late_rejected\n");
}

const privateHook = new AsyncLocalStorage<boolean>();
export function confidential<T>(fn: () => T) { return privateHook.run(true, fn); }

export function protectPipes(environment: ChildEnvironment) {
  const log = (...args: unknown[]) => {
    if (privateHook.getStore()) return;
    // A structured value may be a request, an account or the plugin's entire environment.
    const safe = args.map((x) => x instanceof Error ? x.message : x && typeof x === "object" ? "[redacted]" : x);
    writeLog(consoleText(format(...safe)) + "\n");
  };
  console.log = console.info = console.warn = console.debug = console.error = console.dir = log;
  process.stdout.write = process.stderr.write.bind(process.stderr);
  for (const name of ["spawn", "spawnSync"] as const) {
    const run = Bun[name];
    Object.assign(Bun, { [name]: (a: Record<string, unknown> | string[], b?: Record<string, unknown>) =>
      Reflect.apply(run, Bun, Array.isArray(a) ? [a, childOptions(environment, b)] : [childOptions(environment, a)]) });
  }
}

const object = (x: unknown): x is Record<string, unknown> => !!x && typeof x === "object" && !Array.isArray(x);
const uint = (x: unknown): x is number => typeof x === "number" && Number.isInteger(x) && x >= 0 && x <= 0xffffffff;
const fields = (x: object, names: string[]) => Object.keys(x).every((k) => names.includes(k));
const switches = (x: unknown) => object(x) && Object.values(x).every((v) => object(v) && Object.values(v).every((b) => typeof b === "boolean"));
const choices = (x: unknown) => x === undefined || (object(x) && Object.values(x).every(row =>
  object(row) && Object.values(row).every(v => typeof v === "string")));
const policy = (x: unknown) => x === undefined || (object(x) && fields(x, ["http", "https", "bypass", "system", "httpSocks", "httpsSocks"])
  && [x.httpSocks, x.httpsSocks].every(v => v === undefined || typeof v === "boolean")
  && typeof x.http === "string" && typeof x.https === "string" && (x.system === undefined || typeof x.system === "boolean")
  && Array.isArray(x.bypass) && x.bypass.every(v => typeof v === "string"));

const identity = (x: unknown) => typeof x === "string" && /^[1-9][0-9]{0,19}$/.test(x);
// Rust may encode the other platform's file identity as null.
function authVersion(x: unknown) {
  return object(x) && fields(x, ["modified", "size", "created", "inode"]) && identity(x.modified)
    && typeof x.size === "number" && Number.isSafeInteger(x.size) && x.size >= 0
    && ((identity(x.created) && x.inode == null) || (identity(x.inode) && x.created == null));
}

export function valid(x: unknown): x is ToHost {
  if (!object(x) || x.v !== "1" || !uint(x.id) || !x.id) return false;
  const only = (...keys: string[]) => fields(x, ["method", "v", "id", ...keys]);
  switch (x.method) {
    case "authReserved": return only("ticket", "granted") && uint(x.ticket) && x.ticket > 0 && typeof x.granted === "boolean";
    case "authResult": return only("serial", "status", "previous", "version") && uint(x.serial) && x.serial > 0
      && authStatuses.includes(x.status as AuthResult["status"])
      && (x.previous === undefined || authVersion(x.previous)) && (x.version === undefined || authVersion(x.version));
    case "init": {
      const p = x.params;
      return only("params") && object(p) && fields(p, ["plugins", "directory", "config", "prefer", "providerOptions", "serial", "heavyMb"])
        && typeof p.directory === "string" && object(p.config) && object(p.prefer) && Object.values(p.prefer).every((v) => typeof v === "string")
        && typeof p.serial === "boolean" && uint(p.heavyMb) && switches(p.providerOptions)
        && Array.isArray(p.plugins) && p.plugins.every((v) => object(v) && fields(v, ["spec", "target", "options"])
          && typeof v.spec === "string" && typeof v.target === "string" && (v.options == null || object(v.options)));
    }
    case "expire": return only("index", "phase") && uint(x.index) && (x.phase === "import" || x.phase === "config");
    case "setProviderOptions": return only("options") && switches(x.options);
    case "credit": return only("n") && uint(x.n) && x.n > 0 && x.n <= 524288;
    case "upload": return only("offset", "data") && uint(x.offset) && typeof x.data === "string" && x.data.length <= 87384;
    case "commitLogin": return only("handle", "guard") && typeof x.handle === "string" &&
      (x.guard === undefined || validGuard(x.guard));
    case "cancelLogin": return only("handle") && typeof x.handle === "string";
    case "callback": {
      const r = x.reply;
      return only("handle", "reply") && typeof x.handle === "string" && (r === "auto" ||
        (object(r) && Object.keys(r).length === 1 && (typeof r.callbackUrl === "string" || typeof r.code === "string")));
    }
    case "prompt": case "validate": case "apiKey": case "authorize": {
      const p = x.params;
      const shape = x.method === "validate" ? only("params", "field", "value") && typeof x.field === "string" && typeof x.value === "string"
        : x.method === "apiKey" ? only("params", "key") && typeof x.key === "string" : only("params");
      return shape && object(p) && fields(p, ["provider", "account", "binding", "proxy", "global", "index", "inputs", "attempt"])
        && policy(p.global)
        && (p.attempt === undefined || typeof p.attempt === "string")
        && [p.provider, p.account, p.binding, p.proxy].every(v => typeof v === "string") && uint(p.index)
        && object(p.inputs) && Object.values(p.inputs).every(v => typeof v === "string");
    }
    case "signOut": case "usage": case "checkin": case "legacyCheckin": {
      const p = x.params;
      const shape = x.method === "signOut" ? only("params", "guard") && (x.guard === undefined || validGuard(x.guard))
        : x.method === "legacyCheckin" ? only("params", "tag") && typeof x.tag === "string" && /^[0-9a-f]{64}$/.test(x.tag)
        : only("params");
      return shape && object(p) && fields(p, ["provider", "account", "binding", "proxy", "global"])
        && policy(p.global) && [p.provider, p.account, p.binding, p.proxy].every(v => typeof v === "string");
    }
    case "fetch": {
      const p = x.params;
      return only("params", "window", "body", "bodyBytes") && x.window === 524288 && object(p)
        && fields(p, ["provider", "account", "binding", "model", "path", "method", "headers", "session", "proxy", "global", "sdk"])
        && policy(p.global)
        && (p.sdk === undefined || (object(p.sdk) && fields(p.sdk, ["npm", "apiId", "url", "base"])
          && [p.sdk.npm, p.sdk.apiId, p.sdk.url, p.sdk.base].every(v => typeof v === "string")))
        && (p.binding === undefined || typeof p.binding === "string")
        && [p.provider, p.account, p.model, p.path, p.method, p.session, p.proxy].every(v => typeof v === "string")
        && object(p.headers) && Object.values(p.headers).every(v => typeof v === "string")
        && (x.body === undefined || typeof x.body === "string")
        && (x.bodyBytes === undefined || (x.body === undefined && uint(x.bodyBytes) && x.bodyBytes > 0));
    }
    case "providers": return only("proxies", "bindings", "global", "inventory") && choices(x.proxies) && choices(x.bindings)
      && policy(x.global) && (x.inventory === undefined || typeof x.inventory === "boolean");
    case "retireLogins": case "ping": case "abort": case "shutdown": return only();
    default: return false;
  }
}

export async function readFrames(dispatch: (request: ToHost) => void) {
  const decoder = new TextDecoder("utf-8", { fatal: true });
  let parts: Buffer[] = [];
  let size = 0;
  for await (const chunk of process.stdin) {
    const bytes = Buffer.from(chunk);
    for (let start = 0; start < bytes.length;) {
      const end = bytes.indexOf(10, start);
      const part = bytes.subarray(start, end < 0 ? bytes.length : end);
      size += part.length;
      if (size > frameLimit) process.exit(1);
      parts.push(part);
      if (end < 0) break;
      const frame: unknown = JSON.parse(decoder.decode(Buffer.concat(parts, size)));
      if (!valid(frame)) process.exit(1);
      dispatch(frame);
      start = end + 1;
      parts = [];
      size = 0;
    }
  }
  if (size) process.exit(1);
}
