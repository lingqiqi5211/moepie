import { isUtf8 } from "node:buffer";
import { closeSync, fsyncSync, openSync, readFileSync, renameSync, statSync, unlinkSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";

// OpenCode factories may call client.auth.set before init returns. Preserve the
// 0.1.x exclusive-create lock across retiring hosts and re-read under the lock.
const file = resolve("plugin-auth.json");
const lock = file + ".lock";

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

function acquire() {
  const start = Date.now();
  for (;;) {
    try {
      closeSync(steady(() => openSync(lock, "wx", 0o600)));
      return;
    } catch (e) {
      if ((e as NodeJS.ErrnoException).code !== "EEXIST" || Date.now() - start > 20_000) throw e;
    }
    try {
      if (Date.now() - statSync(lock).mtimeMs > 10_000) unlinkSync(lock);
    } catch { /* another writer just finished */ }
    Bun.sleepSync(5);
  }
}

function save(path: string, bytes: string | Uint8Array) {
  const tmp = `${path}.${crypto.randomUUID()}.tmp`;
  const fd = openSync(tmp, "wx", 0o600);
  try {
    try {
      writeFileSync(fd, bytes);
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

export function changeAuth(id: string, body?: object) {
  acquire();
  let failed = false;
  try {
    let current: Buffer | undefined;
    try { current = steady(() => readFileSync(file)); }
    catch (e) {
      if ((e as NodeJS.ErrnoException).code !== "ENOENT") throw e;
    }
    // Deletion is intentional in 0.1.x. Start empty and leave any old backup alone.
    const own = current === undefined ? {} : parse(current);
    const all = own ?? recover();
    const previous = Object.hasOwn(all, id) ? all[id] : undefined;
    // A recovered value must be written back even if the requested edit is a no-op.
    if (own && JSON.stringify(previous) === JSON.stringify(body)) return;
    if (body) Object.defineProperty(all, id, { value: body, enumerable: true, configurable: true });
    else delete all[id];
    if (current !== undefined) save(own ? file + ".bak" : `${file}.bad-${crypto.randomUUID()}`, current);
    save(file, JSON.stringify(all, null, 2) + "\n");
  } catch (e) {
    failed = true;
    throw e;
  } finally {
    // Retry only our own release. A stale lock must be rechecked on each attempt.
    try { steady(() => unlinkSync(lock)); }
    catch (e) { if (!failed) throw e; }
  }
}
