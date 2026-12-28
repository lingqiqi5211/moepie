import { signingIn } from "./accounts.ts";
import type { Context } from "./context.ts";
import { object, text } from "./projection.ts";

export type PublicSeat = {
  key: string; type: "api"; accountId: string; seat: string; binding: string;
  get(): Promise<{ type: "api"; key: string }>;
  run<T>(work: () => T): T;
};

// A disabled subscription directory never falls back to a saved account. Only
// an unambiguous API method that needs no input can issue a public key here.
export async function publicSeat(context: Context, id: string, end: AbortSignal) {
  const methods = context.owners.get(id)?.hooks.auth?.methods;
  if (!methods?.length || !methods.every(m => m?.type === "api" && m.keyless === true && typeof m.authorize === "function")) return;
  const method = methods[0];
  if (!method?.authorize || method.prompts?.length || method.ask) return;
  const existing = context.publicSeats.get(id);
  if (existing) return existing;
  const stopped = Promise.withResolvers<undefined>();
  const cancel = () => stopped.resolve(undefined);
  end.addEventListener("abort", cancel, { once: true });
  try {
    end.throwIfAborted();
    const value = object(await Promise.race([stopped.promise, signingIn(id, () => method.authorize!({}))]));
    const key = text(value.key);
    if (end.aborted || value.type !== "success" || !key || "access" in value || "refresh" in value ||
        (value.provider != null && value.provider !== id)) return;
    const seat: PublicSeat = {
      key: id, type: "api", accountId: "", seat: "", binding: crypto.randomUUID(),
      get: async () => ({ type: "api", key }), run: work => signingIn(id, work),
    };
    if (!context.publicSeats.has(id)) context.publicSeats.set(id, seat);
    return context.publicSeats.get(id);
  } catch { return; }
  finally { end.removeEventListener("abort", cancel); }
}
