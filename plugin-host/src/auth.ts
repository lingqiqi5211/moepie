import { packageBound, seatBody } from "./seat.ts";
import { isUtf8 } from "node:buffer";
import { closeSync, fstatSync, fsyncSync, openSync, readFileSync, renameSync, statSync, unlinkSync, utimesSync, writeFileSync, type BigIntStats } from "node:fs";
import type { AuthVersion } from "./wire.ts";
import { resolve } from "node:path";

// OpenCode factories may call client.auth.set before init returns. Preserve the
// 0.1.x exclusive-create lock across retiring hosts and re-read under the lock.
// Capture policy before any plugin runs. A change starts a new generation.
export const publicOnly = process.env.MOEPIE_PLUGIN_PUBLIC_ONLY === "1";
const file = resolve("plugin-auth.json");
export { file as authFile };
const lock = file + ".lock";
export const authWriteWait = 20_000;

function steady<T>(attempt: () => T): T {
  for (let i = 0; ; i++) {
    try { return attempt(); }
    catch (e) {
      const code = (e as NodeJS.ErrnoException).code;
      if (process.platform !== "win32" || i >= 50 || !code || !["EPERM", "EACCES", "EBUSY"].includes(code)) throw e;
      Bun.sleepSync(10);
    }
  }
}

function tryAcquire(marker: string, end: number) {
  try { steady(() => writeFileSync(lock, marker, { flag: "wx", mode: 0o600 })); }
  catch (e) {
    if ((e as NodeJS.ErrnoException).code !== "EEXIST" || Date.now() > end) throw failure("Cannot lock saved sign-ins", e);
    try {
      if (Date.now() - statSync(lock).mtimeMs > 10_000) {
        const owner = readFileSync(lock, "utf8");
        if (Date.now() - statSync(lock).mtimeMs > 10_000 && readFileSync(lock, "utf8") === owner) unlinkSync(lock);
      }
    } catch { /* another writer just finished */ }
    return false;
  }
  return true;
}

function save(path: string, bytes: string | Uint8Array, previous?: AuthVersion) {
  const tmp = `${path}.${crypto.randomUUID()}.tmp`;
  const fd = openSync(tmp, "wx", 0o600);
  try {
    try {
      writeFileSync(fd, bytes);
      if (previous && fstatSync(fd, { bigint: true }).mtimeNs <= BigInt(previous.modified)) {
        // Keep a version change even if the clock or filesystem rounds two
        // replacements to the same time. Verify the resulting timestamp.
        const next = Number(BigInt(previous.modified) / 1_000_000n + 2n) / 1000;
        utimesSync(tmp, next, next);
        if (fstatSync(fd, { bigint: true }).mtimeNs <= BigInt(previous.modified)) throw new Error("Saved sign-in version did not advance");
      }
      fsyncSync(fd);
    } finally { closeSync(fd); }
    steady(() => renameSync(tmp, path));
  } catch (e) {
    try { unlinkSync(tmp); } catch { /* preserve the write error */ }
    throw e;
  }
}

function parse(bytes: Buffer): Record<string, unknown> | undefined {
  // A replacement character inside a JSON string would silently change a credential.
  if (!isUtf8(bytes)) return;
  try {
    const value = JSON.parse(bytes.toString("utf8"));
    if (value && typeof value === "object" && !Array.isArray(value)) return value;
  } catch { /* try the last good copy */ }
}

function recover() {
  try {
    const backup = parse(steady(() => readFileSync(file + ".bak")));
    if (backup) return backup;
  } catch { /* keep the local path out of the plugin error */ }
  throw new Error("Cannot read saved sign-ins");
}

function failure(message: string, cause: unknown) {
  const error = cause as NodeJS.ErrnoException | undefined;
  return Object.assign(new Error(message), { code: error?.code, syscall: error?.syscall });
}

function state() {
  let current: Buffer | undefined;
  try { current = steady(() => readFileSync(file)); }
  catch (e) {
    if ((e as NodeJS.ErrnoException).code !== "ENOENT") throw failure("Cannot read saved sign-ins", e);
  }
  // Deletion is intentional in 0.1.x. Start empty and leave any old backup alone.
  const own = current === undefined ? {} : parse(current);
  return { current, healthy: !!own, all: own ?? recover() };
}

// Trusted host code only. Each read parses a new snapshot. Hooks see one slot.
export function readAuth() {
  if (publicOnly) throw new Error("Account discovery disabled");
  return state().all;
}

function version(stat: BigIntStats): AuthVersion | undefined {
  if (!stat.isFile() || stat.mtimeNs <= 0n || !Number.isSafeInteger(Number(stat.size))) return;
  const base = { modified: String(stat.mtimeNs), size: Number(stat.size) };
  if (process.platform === "win32") {
    return stat.birthtimeNs > 0n ? { ...base, created: String(stat.birthtimeNs) } : undefined;
  }
  return stat.ino > 0n ? { ...base, inode: String(stat.ino) } : undefined;
}

export function authVersion() {
  if (publicOnly) return;
  try { return version(steady(() => statSync(file, { bigint: true }))); }
  catch { return; }
}

export function sameVersion(a: AuthVersion | undefined, b: AuthVersion | undefined) {
  return !!a && !!b && a.modified === b.modified && a.size === b.size && a.created === b.created && a.inode === b.inode;
}

const changes: { before: AuthVersion; after: AuthVersion; slots: string[] }[] = [];

function changed(before: AuthVersion | undefined, slots: string[]) {
  const after = authVersion();
  if (before && after && !sameVersion(before, after)) {
    if (changes.length === 64) changes.shift();
    changes.push({ before, after, slots });
  }
  return after;
}

export function followAuth(key: string, observed: AuthVersion) {
  // Only this Bun's uninterrupted chain proves that an edit belonged to
  // another slot. Rust still compares the last proven version under lock.
  let latest = observed;
  for (const change of changes) {
    if (!sameVersion(change.before, latest)) continue;
    if (change.slots.includes(key)) return;
    latest = change.after;
  }
  return latest;
}

export function continuingAuth(key: string, began: AuthVersion) {
  const followed = followAuth(key, began);
  const current = authVersion();
  if (sameVersion(followed, current)) return current;
}

// Read bytes and identity from one open file. A recovered copy is readable
// for serving, but cannot attest to the current primary for lapse writes.
export function observeAuth() {
  if (publicOnly) throw new Error("Account discovery disabled");
  let fd: number;
  try { fd = steady(() => openSync(file, "r")); }
  catch (e) {
    if ((e as NodeJS.ErrnoException).code === "ENOENT") return { all: {} as Record<string, unknown> };
    throw failure("Cannot read saved sign-ins", e);
  }
  try {
    const before = version(fstatSync(fd, { bigint: true }));
    const all = parse(readFileSync(fd));
    const after = version(fstatSync(fd, { bigint: true }));
    return { all: all ?? recover(), version: all && sameVersion(before, after) ? after : undefined };
  } finally { closeSync(fd); }
}

type Decision<T> = { result: T } | { result: T; id: string; body?: object; duplicates?: string[]; reconnect?: boolean;
  saved?: (version: AuthVersion | undefined) => void };

// A decision without an id is a pure refusal, even for a damaged primary.
// A decision with an id and no body deletes the slot. No hooks run under lock.
type Decide<T> = (snapshot: Readonly<Record<string, unknown>>) => Decision<T>;

export function editAuth<T>(decide: Decide<T>): T {
  if (publicOnly) throw new Error("Account discovery disabled");
  const marker = crypto.randomUUID(), end = Date.now() + authWriteWait;
  while (!tryAcquire(marker, end)) Bun.sleepSync(5);
  return editLocked(marker, decide);
}

// Login operations must still receive abort, retirement and shutdown frames
// while a legacy writer holds the lock. The decision is synchronous once held.
export async function editAuthWhenReady<T>(check: () => void, decide: Decide<T>): Promise<T> {
  if (publicOnly) throw new Error("Account discovery disabled");
  const marker = crypto.randomUUID(), end = Date.now() + authWriteWait;
  for (;;) {
    check();
    if (tryAcquire(marker, end)) return editLocked(marker, decide);
    await Bun.sleep(5);
  }
}

function editLocked<T>(marker: string, decide: Decide<T>): T {
  let failed = false;
  try {
    const { current, healthy, all } = state();
    const edit = decide(structuredClone(all));
    if (!("id" in edit)) return edit.result;
    const { id, body, duplicates = [], reconnect, saved } = edit;
    const previous = Object.hasOwn(all, id) ? all[id] : undefined;
    const unchanged = healthy && !duplicates.length && JSON.stringify(previous) === JSON.stringify(body);
    if (unchanged && !reconnect) {
      if (saved) saved(authVersion());
      return edit.result;
    }
    const prior = current && authVersion();
    if (unchanged && current) {
      // A re-login is a new authorization even when the stored bytes match.
      save(file, current, prior);
      const after = changed(prior, [id]);
      saved?.(after);
      return edit.result;
    }
    for (const key of duplicates) delete all[key];
    if (body) Object.defineProperty(all, id, { value: body, enumerable: true, configurable: true });
    else delete all[id];
    const bytes = JSON.stringify(all, null, 2) + "\n";
    if (current !== undefined) save(healthy ? file + ".bak" : `${file}.bad-${crypto.randomUUID()}`, current);
    save(file, bytes, prior);
    const after = changed(prior, [id, ...duplicates]);
    saved?.(after);
    return edit.result;
  } catch (error) {
    failed = true;
    if (error instanceof Error && error.message === "Cannot read saved sign-ins") throw error;
    throw failure("Cannot update saved sign-ins", error);
  } finally {
    try {
      steady(() => {
        if (readFileSync(lock, "utf8") === marker) unlinkSync(lock);
      });
    } catch (error) { if (!failed) throw failure("Cannot unlock saved sign-ins", error); }
  }
}

export function changeAuth(id: string, body?: object) {
  // Plugin objects can implement getters or toJSON. Serialize before taking the lock.
  const copy = body && JSON.parse(JSON.stringify(body));
  if (body && (!copy || typeof copy !== "object")) throw new Error("Invalid sign-in");
  editAuth(all => {
    const previous = Object.hasOwn(all, id) ? all[id] : undefined;
    // Imports, config callbacks and detached hooks have no selected seat.
    if (packageBound(previous)) throw new Error("Select the saved sign-in first");
    return { id, body: copy && seatBody(copy, previous), result: undefined };
  });
}
