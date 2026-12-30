import { Refusal, signingIn, slots, type Accounts } from "./accounts.ts";
import { authFile, authWriteWait, editAuthWhenReady, readAuth } from "./auth.ts";
import { lockRenew } from "./renew-lock.ts";
import type { Hooks } from "./context.ts";
import { object, text, type ObjectMap } from "./projection.ts";
import { forHook, permitsPackage, seatBody } from "./seat.ts";
import { revision } from "./refresh.ts";
import type { AuthVersion, Target } from "./wire.ts";

type Auth = NonNullable<Hooks["auth"]>;
const own = (all: ObjectMap, key: string) => Object.hasOwn(all, key) ? all[key] : undefined;
const who = (a: ObjectMap) => text(a.accountId ?? object(a.metadata).email ?? a.email);
const secret = (a: ObjectMap) => text(a.type === "oauth" ? a.refresh ?? a.access : a.key);

function matches(auth: Auth, next: ObjectMap, prior: ObjectMap) {
  let verdict: unknown;
  try { verdict = auth.same?.(forHook(next), forHook(prior)); }
  catch { /* use the legacy identity rules */ }
  const uid = text(next.uid), other = text(prior.uid);
  const name = who(next), before = who(prior);
  const renamed = !!uid && uid === other && name !== before && (name === uid || before === uid);
  const equal = typeof verdict === "boolean" ? verdict : renamed || (name ?
    name === before && !(uid && other && uid !== other) :
    !before && next.type === prior.type && !!secret(next) && secret(next) === secret(prior));
  return { equal, definite: verdict === true, keepName: renamed || verdict === true };
}

export function observe(accounts: Accounts, auth: Auth, target: Target, spec: string) {
  const { provider, account, binding } = target;
  if (!provider || provider.includes("#") || (!!account !== !!binding) || (account && account.split("#")[0] !== provider)) {
    throw new Refusal("invalid_request");
  }
  const all = readAuth(), keys = slots(all, provider).filter(key => permitsPackage(all[key], spec));
  if (account) {
    if (!keys.includes(account)) throw new Refusal("account_changed");
    accounts.check(account, binding, own(all, account));
  }
  const seen = new Map(keys.map(k => [k, revision(all[k])]));
  const fresh = Object.hasOwn(all, provider) ? provider + "#" + crypto.randomUUID().slice(0, 6) : provider;
  const key = auth.single ? keys[0] ?? fresh : fresh;
  if (key === fresh && Object.hasOwn(all, key)) throw new Refusal("account_changed");
  return { provider, account, binding, key, seen, spec };
}

export function credential(provider: string, result: unknown, inputs?: Record<string, string>, key?: string) {
  const r = object(JSON.parse(JSON.stringify(result ?? null)));
  if (r.type !== "success" || (r.provider != null && r.provider !== provider)) throw new Refusal("refused");
  if ("refresh" in r || (!inputs && !("key" in r) && text(r.access))) {
    const { type, provider: ignored, refresh = "", access, expires, ...extra } = r;
    if (!text(refresh) && !text(access)) throw new Refusal("refused");
    return { type: "oauth", refresh, access, expires, ...extra };
  }
  const metadata = { ...inputs, ...object(r.metadata) };
  if (!text(r.key ?? key)) throw new Refusal("refused");
  return { type: "api", key: r.key ?? key, ...(Object.keys(metadata).length ? { metadata } : {}) };
}

// A re-login may only replace the selected identity. Compare the target and
// any confirmed duplicates against the start of the attempt before saving.
export function prepareLogin(auth: Auth, start: ReturnType<typeof observe>, body: ObjectMap) {
  const { provider, account, binding, key, seen, spec } = start;
  const all = readAuth();
  const keys = slots(all, provider).filter(key => permitsPackage(all[key], spec)).sort((a, b) => a === account ? -1 : b === account ? 1 : 0);
  let id = "", keepName = "";
  const duplicates: string[] = [];
  for (const k of keys) {
    const prior = object(all[k]);
    const match = signingIn(key, () => matches(auth, body, prior));
    if (!id && match.equal) {
      id = k;
      if (match.keepName) keepName = text(prior.accountId);
    } else if (match.definite) duplicates.push(k);
  }
  if (account && id !== account) throw new Refusal("account_changed");
  const matched = !!id;
  id ||= key;
  const touched = new Set([account, id, ...duplicates].filter(Boolean));
  if (keepName) body = { ...body, accountId: keepName };
  return { id, account, binding, duplicates, touched, seen, body: seatBody(body, own(all, id), !matched) };
}

type Write = { check: () => void; allowed: () => boolean };

export async function saveLogin(accounts: Accounts, plan: ReturnType<typeof prepareLogin>, write: Write) {
  const { id, account, binding, duplicates, touched, seen, body } = plan;
  const reconnect = seen.has(id);
  const deadline = performance.now() + authWriteWait;
  const check = () => {
    write.check();
    if (performance.now() >= deadline) throw new Refusal("invalid_state");
  };
  const locks: Awaited<ReturnType<typeof lockRenew>>[] = [];
  let version: AuthVersion | undefined;
  try {
    // Lock only existing credentials, in a fixed order, before taking the
    // short write lock. A prepared re-login never holds either lock for a hook.
    for (const slot of [...touched].filter(slot => seen.has(slot)).sort()) {
      locks.push(await lockRenew(authFile, slot, check));
    }
    const refused = await editAuthWhenReady<"invalid_state" | "account_changed" | undefined>(check, now => {
      try { check(); }
      catch (error) {
        if (error instanceof Refusal && error.code === "invalid_state") return { result: error.code };
        throw error;
      }
      if (!write.allowed() || locks.some(lock => !lock.owns())) return { result: "account_changed" };
      if (account) {
        try { accounts.check(account, binding, own(now, account)); }
        catch { return { result: "account_changed" }; }
      }
      for (const slot of touched) {
        if ((seen.get(slot) ?? revision(undefined)) !== revision(own(now, slot))) return { result: "account_changed" };
      }
      return { id, body, duplicates, reconnect, result: undefined, saved: saved => { version = saved; } };
    });
    if (refused) throw new Refusal(refused);
  } finally {
    for (const lock of locks.reverse()) lock.release();
  }
  if (reconnect) accounts.reconnected(id, body, version);
  else accounts.changed(id, revision(body));
  for (const duplicate of duplicates) accounts.changed(duplicate, revision(undefined));
  return id;
}

export async function signOut(accounts: Accounts, target: Target, write: Write, spec: string) {
  const { provider, account, binding } = target;
  if (!account || account.split("#")[0] !== provider) throw new Refusal("invalid_request");
  if (!await editAuthWhenReady(write.check, now => {
    if (!write.allowed() || !permitsPackage(own(now, account), spec)) return { result: false };
    try { accounts.check(account, binding, own(now, account)); }
    catch { return { result: false }; }
    return { id: account, result: true };
  })) throw new Refusal("account_changed");
  accounts.changed(account, revision(undefined));
}
