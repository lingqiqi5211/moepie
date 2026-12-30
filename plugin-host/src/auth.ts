import { isUtf8 } from "node:buffer";
import { createHash } from "node:crypto";
import { closeSync, fstatSync, openSync, readFileSync, readSync, statSync, type BigIntStats } from "node:fs";
import { resolve } from "node:path";
import { initAuth, Refusal, saveAuth } from "./auth-commit.ts";
import { confidential } from "./pipes.ts";
import { packageBound, seatBody } from "./seat.ts";
import type { AuthChange, AuthKind, AuthVersion } from "./wire.ts";

// Capture policy before any plugin runs. A change starts a new generation.
export const publicOnly = process.env.MOEPIE_PLUGIN_PUBLIC_ONLY === "1";
export const authFile = resolve("plugin-auth.json");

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
    const backup = parse(steady(() => readFileSync(authFile + ".bak")));
    if (backup) return backup;
  } catch { /* keep the local path out of the plugin error */ }
  throw new Error("Cannot read saved sign-ins");
}

function failure(message: string, cause: unknown) {
  const error = cause as NodeJS.ErrnoException | undefined;
  return Object.assign(new Error(message), { code: error?.code, syscall: error?.syscall });
}

// Trusted host code only. Each read parses a new snapshot. Hooks see one slot.
export function readAuth() {
  if (publicOnly) throw new Error("Account discovery disabled");
  let current: Buffer;
  try { current = steady(() => readFileSync(authFile)); }
  catch (e) {
    // Deletion is intentional in 0.1.x. Leave any old backup alone.
    if ((e as NodeJS.ErrnoException).code === "ENOENT") return {};
    throw failure("Cannot read saved sign-ins", e);
  }
  return parse(current) ?? recover();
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
  try { return version(steady(() => statSync(authFile, { bigint: true }))); }
  catch { return; }
}

export function sameVersion(a: AuthVersion | undefined, b: AuthVersion | undefined) {
  return !!a && !!b && a.modified === b.modified && a.size === b.size && a.created === b.created && a.inode === b.inode;
}

const changes: { before: AuthVersion; after: AuthVersion; slots: string[] }[] = [];

export function followAuth(key: string, observed: AuthVersion) {
  // Receipts for independent saves can arrive out of order. Only an
  // uninterrupted chain of this host's receipts can attest to other slots.
  let latest = observed;
  for (let i = 0; i < changes.length; i++) {
    const change = changes.find(entry => sameVersion(entry.before, latest));
    if (!change) return latest;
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
  try { fd = steady(() => openSync(authFile, "r")); }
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

export function copyAuth(body: object | undefined) {
  if (body === undefined) return;
  try {
    const copy: unknown = confidential(() => JSON.parse(JSON.stringify(body)));
    if (copy && typeof copy === "object" && !Array.isArray(copy)) return copy as Record<string, unknown>;
  } catch { /* serialization errors may contain credential text */ }
  throw new Refusal("invalid_request");
}

export function renewMarker(key: string, owns: () => boolean) {
  const digest = createHash("sha256").update(key).digest("hex").slice(0, 16);
  if (!owns()) throw new Refusal("account_changed");
  try {
    const fd = openSync(`${authFile}.renew-${digest}.lock`, "r");
    try {
      const bytes = Buffer.alloc(256);
      const size = readSync(fd, bytes, 0, bytes.length, null);
      if (size > 0 && size < bytes.length && isUtf8(bytes.subarray(0, size)) && owns()) {
        return bytes.toString("utf8", 0, size);
      }
    } finally { closeSync(fd); }
  } catch { /* the marker is no longer usable */ }
  throw new Refusal("account_changed");
}

export function authChange(all: Record<string, unknown>, change: {
  key: string; body?: object; duplicates?: string[]; markers?: Record<string, string>; reconnect?: boolean;
}): AuthChange {
  const { key, body, duplicates = [], markers = {}, reconnect = false } = change;
  const expected: AuthChange["expected"] = Object.create(null);
  for (const slot of [key, ...duplicates]) expected[slot] = Object.hasOwn(all, slot) ? JSON.stringify(all[slot]) : null;
  return { key, body: body && JSON.stringify(body), expected, markers, reconnect };
}

export async function commitAuth(kind: AuthKind, change: AuthChange, options?: Parameters<typeof saveAuth>[2]) {
  if (publicOnly) throw new Refusal("invalid_state");
  const { previous, version } = await saveAuth(kind, change, options);
  if (kind !== "check" && previous && version && !sameVersion(previous, version)) {
    if (changes.length === 64) changes.shift();
    changes.push({ before: previous, after: version, slots: Object.keys(change.expected) });
  }
  return { previous, version };
}

export async function changeAuth(index: number, id: string, body?: object) {
  if (publicOnly) throw new Refusal("invalid_state");
  initAuth(index);
  const copy = copyAuth(body);
  const all = readAuth();
  const prior = Object.hasOwn(all, id) ? all[id] : undefined;
  // Imports and config callbacks have no selected seat.
  if (packageBound(prior)) throw new Refusal("account_changed");
  await commitAuth("set", authChange(all, { key: id, body: copy && seatBody(copy, prior) }));
}
