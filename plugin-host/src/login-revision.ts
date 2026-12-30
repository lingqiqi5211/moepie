import { closeSync, fstatSync, lstatSync, openSync, readSync, statSync } from "node:fs";
import { resolve } from "node:path";
import type { WriteGuard } from "./wire.ts";

// Fixed paths shared with rpc::login::ConfigRevision. Capture them before any
// plugin loads. Bun checks before sending the change and Rust checks at commit.
const files = ["plugins.json", "plugins.json.bak", "settings.json", "v2/providers.json", "v2/gateway.json"].map(x => resolve(x));
const limit = 8 << 20;

export function validGuard(value: unknown): value is WriteGuard {
  if (!value || typeof value !== "object" || Array.isArray(value)) return false;
  const { config, before } = value as Partial<WriteGuard>;
  return Object.keys(value).length === 2 && typeof before === "number" && Number.isSafeInteger(before) && before > 0 &&
    Array.isArray(config) && config.length === files.length && config.every(x => x === null || typeof x === "string" && /^[0-9a-f]{64}$/.test(x));
}

function fingerprint(file: string): string | null {
  try { lstatSync(file); }
  catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return null;
    throw error;
  }
  if (!statSync(file).isFile()) throw new Error();
  const fd = openSync(file, "r");
  try {
    const stat = fstatSync(fd);
    if (!stat.isFile() || stat.size > limit) throw new Error();
    const bytes = Buffer.alloc(64 << 10);
    const hash = new Bun.CryptoHasher("sha256");
    let total = 0;
    for (;;) {
      const size = readSync(fd, bytes, 0, Math.min(bytes.length, limit + 1 - total), null);
      if (size === 0) return hash.digest("hex");
      total += size;
      if (total > limit) throw new Error();
      hash.update(bytes.subarray(0, size));
    }
  } finally { closeSync(fd); }
}

export function matchesConfig(guard: WriteGuard) {
  try { return files.every((file, i) => fingerprint(file) === guard.config[i]); }
  catch { return false; }
}
