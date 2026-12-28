// This nonce lives only in plugin-auth.json. The public reference is stable
// across rotations but cannot make an old pin follow a reused storage key.
import { createHash } from "node:crypto";
import { object, type ObjectMap } from "./projection.ts";

const field = "__moepieSeat";

export function forHook(value: unknown) {
  const copy = structuredClone(object(value));
  delete copy[field];
  return copy;
}

// Only a new login can mint a nonce. Rotations and same-identity logins
// preserve an existing nonce, including its absence on a legacy credential.
export function seatBody(value: ObjectMap, previous: unknown, create = false) {
  delete value[field];
  const prior = object(previous);
  if (create) value[field] = crypto.randomUUID();
  else if (Object.hasOwn(prior, field)) value[field] = prior[field];
  return value;
}

export function seatRef(provider: string, value: unknown) {
  const row = object(value);
  if (!Object.hasOwn(row, field)) return "";
  const nonce = row[field];
  if (typeof nonce !== "string" || !/^[a-f0-9]{8}-(?:[a-f0-9]{4}-){3}[a-f0-9]{12}$/.test(nonce)) {
    throw new Error("Invalid login identity");
  }
  return createHash("sha256").update(`magpie seat\n${provider}\n${nonce}`).digest("hex").slice(0, 32);
}
