import { createHash } from "node:crypto";
import { object } from "./projection.ts";
import { permitsPackage } from "./seat.ts";
import type { CheckinBinding } from "./wire.ts";

// Only owners of the old site are eligible. A matching provider id alone
// does not grant an unrelated plugin a built-in action.
const owners = new Map([
  ["workbuddy", "@magpie-community/opencode-workbuddy-auth"],
  ["trae-cn", "@magpie-community/opencode-trae-auth"],
  ["qoder", "@magpie-community/opencode-qoder-auth"],
  ["qoder-cn", "@magpie-community/opencode-qoder-auth"],
  ["minimax-code", "@magpie-community/opencode-minimax-auth"],
  ["minimax-code-global", "@magpie-community/opencode-minimax-auth"],
]);

export function legacyOwner(provider: string, spec: string) {
  const pkg = owners.get(provider);
  return !!pkg && (spec === pkg || (spec.startsWith(pkg + "@") &&
    /^\d+\.\d+\.\d+(?:-[A-Za-z0-9.-]+)?$/.test(spec.slice(pkg.length + 1))));
}

function tag(provider: string, identity: string) {
  return createHash("sha256").update("moepie legacy checkin key\n").update(provider + "|" + identity).digest("hex");
}

export function checkinBinding(spec: string, key: string, saved: unknown, hook: unknown, loader: unknown): CheckinBinding | undefined {
  if (!saved || !permitsPackage(saved, spec)) return;
  const provider = key.split("#")[0]!;
  const row = object(saved);
  if (typeof hook === "function") {
    // The old host used whoOf before label disambiguation and truncation.
    const who = row.accountId ?? object(row.metadata).email ?? row.email;
    if (typeof who === "string" && who && ![row.key, row.access, row.refresh].includes(who)) {
      return { kind: "hook", tag: tag(provider, who) };
    }
    return;
  }
  if (hook !== undefined || !legacyOwner(provider, spec)) return;
  const mini = provider === "minimax-code" || provider === "minimax-code-global";
  const field = mini && typeof row.realUserID === "string" && row.realUserID ? "realUserID" : "uid";
  const uid = row[field];
  if (!Object.hasOwn(row, field) || typeof uid !== "string" || !uid) return;
  return { kind: "legacy", tag: tag(provider, uid), runnable: !mini && typeof loader === "function" };
}
