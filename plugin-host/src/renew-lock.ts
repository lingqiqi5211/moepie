import { createHash, randomUUID } from "node:crypto";
import { mkdirSync, readFileSync, statSync, unlinkSync, writeFileSync } from "node:fs";
import { dirname } from "node:path";

const stale = 60_000;

function alive(pid: number) {
  try { process.kill(pid, 0); return true; }
  catch (error) { return (error as NodeJS.ErrnoException).code === "EPERM"; }
}

function owns(path: string, marker: string) {
  try { return readFileSync(path, "utf8") === marker; }
  catch { return false; }
}

function remove(path: string, marker: string) {
  try { if (owns(path, marker)) unlinkSync(path); }
  catch { /* The next holder can recover a stale file. */ }
}

function reclaim(path: string) {
  let marker: string, age: number;
  try {
    marker = readFileSync(path, "utf8");
    age = Date.now() - statSync(path).mtimeMs;
  } catch { return; }
  let abandoned = age > stale;
  try {
    const owner = JSON.parse(marker);
    if (Number.isSafeInteger(owner?.pid) && owner.pid > 0 && owner.pid <= 0x7fffffff) {
      abandoned = !alive(owner.pid) || (Number.isFinite(owner.at) ? Date.now() - owner.at > stale : abandoned);
    }
  } catch { /* An exclusive create may not have finished writing yet. */ }
  if (abandoned) remove(path, marker);
}

// The name, owner marker and grace period must also work with 0.1.x hosts.
// Never use the short plugin-auth.json.lock for an exchange with the vendor.
export async function lockRenew(file: string, slot: string, check = () => {}) {
  const digest = createHash("sha256").update(slot).digest("hex").slice(0, 16);
  const path = `${file}.renew-${digest}.lock`;
  mkdirSync(dirname(file), { recursive: true });
  const deadline = performance.now() + 2 * stale;
  for (let backoff = 10; performance.now() < deadline; backoff = Math.min(500, backoff * 2)) {
    check();
    const marker = JSON.stringify({ pid: process.pid, at: Date.now(), n: randomUUID() });
    try {
      writeFileSync(path, marker, { flag: "wx", mode: 0o600 });
      return { owns: () => owns(path, marker), release: () => remove(path, marker) };
    } catch (error) {
      const code = (error as NodeJS.ErrnoException).code;
      if (code !== "EEXIST" && code !== "EPERM" && code !== "EACCES") break;
    }
    reclaim(path);
    await Bun.sleep(backoff);
  }
  throw new Error("Cannot lock sign-in renewal");
}
