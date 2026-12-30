import { createHash } from "node:crypto";
import { Refusal, type AuthReservation } from "./auth-commit.ts";
import { object, type ObjectMap } from "./projection.ts";
import { forHook, seatBody } from "./seat.ts";
import { lockRenew } from "./renew-lock.ts";
import type { AuthVersion, ErrorCode } from "./wire.ts";

export type Refresh = {
  refreshLead?: number;
  refresh?: (stored: ObjectMap, provider: string) => unknown;
};
type Result = "fresh" | "renewed" | "changed" | "expired" | "temporary" | "waiting" | "failed";
// Only a refusal before contacting the vendor can pass leadership to a waiter.
type Exchange = Result | "unreserved";
type Failure = { revision: string; signIn: number } & (
  | { version: AuthVersion; at: number; result: "temporary" | "expired" }
  | { version?: AuthVersion; result: "unsaved"; code: ErrorCode }
);
type Renewal = { seen: string; signIn: number; began?: AuthVersion; owns: () => boolean; reservation: AuthReservation };
type Storage = {
  file: string;
  read: (slot: string) => unknown;
  signIn: (slot: string) => number;
  observe: (slot: string) => { row: unknown; version?: AuthVersion };
  continuing: (slot: string, version: AuthVersion) => AuthVersion | undefined;
  reserve: (slot: string, binding?: string) => AuthReservation;
  commit: (slot: string, renewal: Renewal, body?: ObjectMap) => Promise<{ saved: boolean; version?: AuthVersion }>;
  notify: (slot: string, result: "expired" | "renewed", seen: string, next: string | undefined, began?: AuthVersion, signIn?: number) => void;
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

async function observe(flight: Promise<Exchange>, signal: AbortSignal, end: number): Promise<Exchange> {
  const waiting = Promise.withResolvers<Result>();
  const detach = () => waiting.resolve("waiting");
  const timer = setTimeout(detach, Math.max(0, end - performance.now()));
  signal.addEventListener("abort", detach, { once: true });
  try { return await Promise.race([flight, waiting.promise]); }
  finally {
    clearTimeout(timer);
    signal.removeEventListener("abort", detach);
  }
}

type Flight = { revision: string; signIn: number; result: Promise<Exchange> };

export class Refreshes {
  private readonly flights = new Map<string, Map<number, Flight>>();
  private readonly failures = new Map<string, Failure>();
  constructor(private readonly storage: Storage) {}

  async fresh(slot: string, hook: Refresh, signal: AbortSignal, binding?: string, expectedRevision?: string): Promise<Result> {
    if (signal.aborted) return "waiting";
    try {
      const signIn = this.storage.signIn(slot);
      const stored = this.storage.read(slot);
      const seen = revision(stored);
      if (expectedRevision !== undefined && seen !== expectedRevision) return "changed";
      if (!due(hook, stored)) return "fresh";
      const failed = this.failures.get(slot);
      if (failed?.revision === seen && failed.signIn === signIn) {
        const current = failed.version && this.storage.continuing(slot, failed.version);
        if (failed.result === "unsaved") {
          if (!failed.version || current) throw new Refusal(failed.code);
        } else if (current && (failed.result === "expired" || Date.now() - failed.at < 30_000)) {
          failed.version = current;
          return failed.result;
        }
      }
      if (failed && failed.signIn <= signIn) this.failures.delete(slot);
      const end = performance.now() + 15_000;
      const check = () => {
        if (signal.aborted || performance.now() >= end) throw new Refusal("cancelled");
      };
      // Resume in each waiter's own call and proxy context. The first live
      // waiter installs the next attempt before the others look in the map.
      for (;;) {
        const current = this.flights.get(slot)?.get(signIn);
        if (!current) break;
        if (current.revision !== seen) return "changed";
        const outcome = await observe(current.result, signal, end);
        if (outcome !== "unreserved") return outcome;
        if (this.storage.signIn(slot) !== signIn) return "changed";
        if (signal.aborted || performance.now() >= end) return "waiting";
      }
      const reservation = this.storage.reserve(slot, binding);
      const result: Promise<Exchange> = this.exchange(slot, hook, seen, signIn, reservation, check).finally(async () => {
        const bySignIn = this.flights.get(slot);
        if (bySignIn?.get(signIn)?.result === result) {
          bySignIn.delete(signIn);
          if (bySignIn.size === 0) this.flights.delete(slot);
        }
        await reservation.release();
      }).catch((error: unknown) => {
        if (error instanceof Refusal) throw error;
        return "failed" as const;
      });
      let bySignIn = this.flights.get(slot);
      if (!bySignIn) {
        bySignIn = new Map();
        this.flights.set(slot, bySignIn);
      }
      bySignIn.set(signIn, { revision: seen, signIn, result });
      const outcome = await observe(result, signal, end);
      if (outcome === "unreserved") throw new Refusal("cancelled");
      return outcome;
    } catch (error) {
      if (error instanceof Refusal) throw error;
      return "failed";
    }
  }

  private async exchange(slot: string, hook: Refresh, seen: string, signIn: number, reservation: AuthReservation, check: () => void): Promise<Exchange> {
    let lock: Awaited<ReturnType<typeof lockRenew>> | undefined;
    try {
      // The old token may stop working the moment the vendor receives the
      // request. Check eligibility after waiting for other hosts to finish.
      try {
        lock = await lockRenew(this.storage.file, slot, check);
        check();
        await reservation.confirm();
      } catch (error) {
        if (error instanceof Refusal && error.code === "cancelled") return "unreserved";
        throw error;
      }
      const { row: stored, version: began } = this.storage.observe(slot);
      if (this.storage.signIn(slot) !== signIn || revision(stored) !== seen || !lock.owns()) return "changed";
      if (!due(hook, stored)) return "fresh";
      const renewal = { seen, signIn, began, owns: lock.owns, reservation };
      let value: unknown;
      try {
        value = await hook.refresh!(forHook(stored), slot.split("#")[0]!);
      } catch (error) {
        if (this.storage.signIn(slot) !== signIn) return "changed";
        const result = object(error).signIn === "expired" ? "expired" : "temporary";
        const { saved, version } = await this.storage.commit(slot, renewal);
        if (!saved || !version || this.storage.signIn(slot) !== signIn) return "changed";
        this.failures.set(slot, { at: Date.now(), revision: seen, signIn, version, result });
        if (result === "expired") this.storage.notify(slot, result, seen, undefined, version, signIn);
        return result;
      }
      if (!value || typeof value !== "object" || Array.isArray(value)) return "fresh";
      if (this.storage.signIn(slot) !== signIn) return "changed";
      // Evaluate any getters, serialization hooks and errors before the write lock.
      const fields = object(JSON.parse(JSON.stringify(value)));
      const body = seatBody({ ...object(stored), ...fields, type: "oauth" }, stored);
      const { saved, version } = await this.storage.commit(slot, renewal, body).catch((error: unknown) => {
        // The vendor already issued a result. A caller must not replay that
        // exchange with the same credential after an unconfirmed save.
        const code = error instanceof Refusal ? error.code : "interrupted";
        if (this.storage.signIn(slot) === signIn) {
          this.failures.set(slot, { revision: seen, signIn, version: began, result: "unsaved", code });
        }
        throw new Refusal(code);
      });
      if (!saved || this.storage.signIn(slot) !== signIn) return "changed";
      this.storage.notify(slot, "renewed", seen, revision(body), version, signIn);
      return "renewed";
    } finally { lock?.release(); }
  }
}
