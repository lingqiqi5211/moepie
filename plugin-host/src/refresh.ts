import { createHash } from "node:crypto";
import type { Renewals } from "./lifetime.ts";
import { object, type ObjectMap } from "./projection.ts";
import { forHook, seatBody } from "./seat.ts";
import { lockRenew } from "./renew-lock.ts";
import type { AuthVersion } from "./wire.ts";

export type Refresh = {
  refreshLead?: number;
  refresh?: (stored: ObjectMap, provider: string) => unknown;
};
type Result = "fresh" | "renewed" | "changed" | "expired" | "temporary" | "waiting" | "failed";
type Failure = { revision: string; version: AuthVersion; at: number; result: "temporary" | "expired" };
type Renewal = { seen: string; began?: AuthVersion; owns: () => boolean };
type Storage = {
  file: string;
  read: (slot: string) => unknown;
  observe: (slot: string) => { row: unknown; version?: AuthVersion };
  continuing: (slot: string, version: AuthVersion) => AuthVersion | undefined;
  // Recheck the slot and its renewal marker under the short write lock.
  commit: (slot: string, renewal: Renewal, body?: ObjectMap) => Promise<{ saved: boolean; version?: AuthVersion }>;
  notify: (slot: string, result: "expired" | "renewed", seen: string, next: string | undefined, began?: AuthVersion) => void;
};

// Only used in Bun. Comparing a slot independently lets changes in other slots stand.
export function revision(value: unknown) {
  return createHash("sha256").update(JSON.stringify(value) ?? "").digest("hex");
}

export function due(hook: Refresh, value: unknown) {
  const stored = object(value);
  if (typeof hook.refresh !== "function" || stored.type !== "oauth") return false;
  const expiry = Number(stored.expires), lead = hook.refreshLead;
  const early = typeof lead === "number" && Number.isFinite(lead) && lead >= 0 ? Math.min(lead, 86_400_000) : 300_000;
  return Number.isFinite(expiry) && expiry > 0 && Date.now() >= expiry - early;
}

async function observe(flight: Promise<Result>, signal: AbortSignal): Promise<Result> {
  const waiting = Promise.withResolvers<Result>();
  const detach = () => waiting.resolve("waiting");
  const timer = setTimeout(detach, 15_000);
  signal.addEventListener("abort", detach, { once: true });
  try { return await Promise.race([flight, waiting.promise]); }
  finally {
    clearTimeout(timer);
    signal.removeEventListener("abort", detach);
  }
}

export class Refreshes {
  private readonly flights = new Map<string, { revision: string; result: Promise<Result> }>();
  private readonly failures = new Map<string, Failure>();
  constructor(private readonly storage: Storage, private readonly renewals: Renewals) {}

  async fresh(slot: string, hook: Refresh, signal: AbortSignal, expected?: string): Promise<Result> {
    if (signal.aborted) return "waiting";
    try {
      const stored = this.storage.read(slot);
      const seen = revision(stored);
      if (expected !== undefined && seen !== expected) return "changed";
      if (!due(hook, stored)) return "fresh";
      const failed = this.failures.get(slot);
      if (failed?.revision === seen && (failed.result === "expired" || Date.now() - failed.at < 30_000)) {
        const current = this.storage.continuing(slot, failed.version);
        if (current) {
          failed.version = current;
          return failed.result;
        }
      }
      this.failures.delete(slot);
      const current = this.flights.get(slot);
      if (current) return current.revision === seen ? observe(current.result, signal) : "changed";
      const saved = this.renewals.begin();
      const result = this.exchange(slot, hook, seen).finally(async () => {
        this.flights.delete(slot);
        await saved();
      }).catch(() => "failed" as const);
      this.flights.set(slot, { revision: seen, result });
      return observe(result, signal);
    } catch { return "failed"; }
  }

  private async exchange(slot: string, hook: Refresh, seen: string): Promise<Result> {
    const lock = await lockRenew(this.storage.file, slot);
    try {
      const { row: stored, version: began } = this.storage.observe(slot);
      if (revision(stored) !== seen || !lock.owns()) return "changed";
      if (!due(hook, stored)) return "fresh";
      const renewal = { seen, began, owns: lock.owns };
      let value: unknown;
      try {
        value = await hook.refresh!(forHook(stored), slot.split("#")[0]!);
      } catch (error) {
        const result = object(error).signIn === "expired" ? "expired" : "temporary";
        const { saved, version } = await this.storage.commit(slot, renewal);
        if (!saved || !version) return "changed";
        this.failures.set(slot, { at: Date.now(), revision: seen, version, result });
        if (result === "expired") this.storage.notify(slot, result, seen, undefined, version);
        return result;
      }
      if (!value || typeof value !== "object" || Array.isArray(value)) return "fresh";
      // Evaluate any getters, serialization hooks and errors before the write lock.
      const fields = object(JSON.parse(JSON.stringify(value)));
      const body = seatBody({ ...object(stored), ...fields, type: "oauth" }, stored);
      const { saved, version } = await this.storage.commit(slot, renewal, body);
      if (!saved) return "changed";
      this.storage.notify(slot, "renewed", seen, revision(body), version);
      return "renewed";
    } finally { lock.release(); }
  }
}
