import { AsyncLocalStorage } from "node:async_hooks";
import { authChange, authFile, commitAuth, continuingAuth, copyAuth, followAuth, observeAuth, readAuth, renewMarker, sameVersion } from "./auth.ts";
import { authWait, endedAuth, Refusal, reserveAuth, waitEndedAuth, type AuthReservation } from "./auth-commit.ts";
import { checkinBinding } from "./checkin-binding.ts";
import type { Renewals } from "./lifetime.ts";
import { lateDiagnostic, send } from "./pipes.ts";
import { object, text } from "./projection.ts";
import { forHook, permitsPackage, seatBody, seatRef } from "./seat.ts";
import { lockRenew } from "./renew-lock.ts";
import { Refreshes, revision, type Refresh } from "./refresh.ts";
import type { AuthVersion, SignIn, SignInProof } from "./wire.ts";
export { Refusal } from "./auth-commit.ts";

const own = (all: Readonly<Record<string, unknown>>, key: string) => Object.hasOwn(all, key) ? all[key] : undefined;
const read = (key: string) => own(readAuth(), key);
const provider = (key: string) => key.split("#")[0]!;

export function slots(all: Record<string, unknown>, id: string) {
  return Object.keys(all).filter(key => (key === id || key.startsWith(id + "#")) && object(all[key]).type)
    .sort();
}

export function identity(value: unknown) {
  const row = object(value);
  const name = text(row.accountId ?? object(row.metadata).email ?? row.email);
  return { type: row.type === "api" || row.type === "oauth" ? row.type : "",
    accountId: [row.key, row.access, row.refresh].includes(name) ? "" : name.slice(0, 200) };
}

type Scope = { key: string; seen: string; signIn: number; binding?: string; readonly?: boolean; signal?: AbortSignal; lifetime?: Renewals;
  owner?: Accounts; authWrites?: Promise<void>; saved?: boolean; expired?: boolean;
  original?: { seen: string; version: AuthVersion; binding: string; seat: string } };
type Renewal = { seen: string; signIn: number; owns: () => boolean; reservation: AuthReservation; began?: AuthVersion };
type Binding = { seen: string; id: string };
const scope = new AsyncLocalStorage<Scope>();

export function account(id: string) {
  const current = scope.getStore();
  return current && provider(current.key) === id ? current.key : id;
}

export function signingIn<T>(key: string, hook: () => T) {
  // The successful return value is staged. Neither a hook nor one of its
  // detached timers can save anything before the revision check.
  return scope.run({ key, seen: "", signIn: 0, readonly: true }, hook);
}

// A lazy Pi iterator can outlive the stack that selected its seat. Capture only
// that seat. Detached work cannot begin a read or write once the iterator ends.
export function piSeat(id: string) {
  const active = scope.getStore();
  if (!active?.owner || !active.lifetime || active.readonly || provider(active.key) !== id) return;
  const { owner, lifetime, key } = active;
  let live = true;
  function checked() {
    if (!live || active!.signal?.aborted) throw new Refusal("invalid_state");
    const row = read(key);
    if (!row || owner.signInOf(key) !== active!.signIn || revision(row) !== active!.seen) throw new Refusal("account_changed");
    return forHook(row);
  }
  return { key, signal: active.signal, revision: () => active.seen,
    read: checked, close() { live = false; },
    async modify(decide: (prior: Record<string, unknown>) => Promise<object | undefined>) {
      checked();
      const seen = active.seen, signIn = active.signIn;
      const reservation = reserveAuth(key, active.binding, lifetime, active.signal);
      try {
        const lock = await lockRenew(authFile, key);
        try {
          await reservation.confirm();
          const prior = checked();
          if (active.seen !== seen || owner.signInOf(key) !== signIn) throw new Refusal("account_changed");
          const next = await decide(prior);
          // A rotation already dispatched may finish after cancellation. The
          // revision and signIn checks in change still protect a new login or removal.
          if (active.seen !== seen || owner.signInOf(key) !== signIn || !lock.owns()) throw new Refusal("account_changed");
          if (next !== undefined) await scope.run(active, () => owner.change(id, next, { seen, signIn, owns: lock.owns, reservation }));
        } finally { lock.release(); }
      } finally { await reservation.release(); }
    },
    async remove() { checked(); await scope.run(active, () => owner.change(id)); },
  };
}

export class Accounts {
  private readonly bindings = new Map<string, Binding>();
  private readonly signIns = new Map<string, number>();
  private readonly refreshes: Refreshes;
  private order = 0;
  private retired = false;
  retire() { this.retired = true; }
  get retiring() { return this.retired; }
  signInOf(key: string) { return this.signIns.get(key) ?? 0; }
  private bumpSignIn(key: string) { this.signIns.set(key, this.signInOf(key) + 1); }
  invalidateSignIn(keys: Iterable<string>) {
    for (const key of keys) this.bumpSignIn(key);
  }
  constructor(private readonly lifetime: Renewals, private readonly invalidate?: (key: string) => void) {
    this.refreshes = new Refreshes({ file: authFile, read, signIn: key => this.signInOf(key), continuing: continuingAuth,
      observe: key => {
        const { all, version } = observeAuth();
        return { row: own(all, key), version };
      },
      reserve: (key, binding) => reserveAuth(key, binding, lifetime),
      commit: async (key, renewal, body) => {
        try { return await this.commitRenewal(key, renewal, body); }
        catch (error) {
          if (error instanceof Refusal && error.code === "account_changed") return { saved: false };
          throw error;
        }
      },
      notify: (key, said, seen, next, version, signIn) => {
        const current = next ?? seen;
        try {
          if (this.signInOf(key) !== signIn) return;
          const observed = observeAuth(), row = own(observed.all, key);
          if (this.signInOf(key) !== signIn || revision(row) !== current) return;
          if (next) this.changed(key, next);
          const binding = this.bind(key, current);
          const proof = this.proof(key, binding, seatRef(provider(key), row), version);
          this.tell(key, binding, said, proof);
        } catch { /* The account can disappear while renewal settles. */ }
      },
    });
  }

  private async commitRenewal(key: string, { seen, signIn, began, owns, reservation }: Renewal, body?: object) {
    const before = Date.now() + authWait;
    const save = async () => {
      const all = readAuth();
      if (this.signInOf(key) !== signIn || revision(own(all, key)) !== seen) throw new Refusal("account_changed");
      if (!body && (!began || !continuingAuth(key, began))) return { saved: false };
      const change = authChange(all, { key, body, markers: { [key]: renewMarker(key, owns) } });
      const { previous, version } = await commitAuth(body ? "renew" : "check", change, { before, reservation });
      if (body) return { saved: true, version };
      // The failure came from the original credential. Its evidence may only
      // advance past successful, known edits to other slots.
      const checked = began && followAuth(key, began);
      return { saved: sameVersion(checked, previous ?? version), version };
    };
    try { return await save(); }
    catch (error) {
      if (!body || !(error instanceof Refusal) || error.code !== "auth_busy" || Date.now() >= before) throw error;
      return await save();
    }
  }

  private bind(key: string, seen: string) {
    const prior = this.bindings.get(key);
    if (prior?.seen === seen) return prior.id;
    if (prior) this.invalidate?.(key);
    const id = crypto.randomUUID();
    this.bindings.set(key, { seen, id });
    return id;
  }

  private observedBinding(key: string, seen: string) {
    const prior = this.bindings.get(key);
    return prior && prior.seen !== seen ? this.changed(key, seen) : this.bind(key, seen);
  }

  inspect(key: string, value: unknown) {
    const binding = this.observedBinding(key, revision(value));
    return { key, binding, seat: seatRef(provider(key), value), ...identity(value) };
  }

  check(key: string, binding: string, value: unknown) {
    const prior = this.bindings.get(key);
    if (!value || !binding || prior?.id !== binding || prior.seen !== revision(value)) throw new Refusal("account_changed");
  }

  private proof(key: string, binding: string, seat: string, version?: AuthVersion): SignInProof | undefined {
    const current = version && followAuth(key, version);
    if (current && this.bindings.get(key)?.id === binding) {
      return { binding, seat, order: ++this.order, version: current };
    }
  }

  private tell(key: string, binding: string, said: SignIn, proof?: SignInProof) {
    void send({ v: "1", type: "signIn", provider: provider(key), account: key, binding, said, ...(proof ? { proof } : {}) });
  }

  private reconnected(key: string, row: unknown, version?: AuthVersion) {
    this.bindings.delete(key);
    this.invalidate?.(key);
    const seen = revision(row);
    this.changed(key, seen);
    const binding = this.bind(key, seen);
    this.tell(key, binding, "renewed", this.proof(key, binding, seatRef(provider(key), row), version));
  }

  saved(key: string, row: unknown, login?: { duplicates: string[]; reconnect: boolean; version?: AuthVersion }) {
    if (login) {
      this.bumpSignIn(key);
      for (const duplicate of login.duplicates) this.bumpSignIn(duplicate);
    }
    try {
      const observed = observeAuth(), seen = revision(row);
      if (revision(own(observed.all, key)) === seen) {
        if (login?.reconnect) {
          const proven = login.version && sameVersion(followAuth(key, login.version), observed.version);
          this.reconnected(key, row, proven ? login.version : undefined);
        } else this.changed(key, seen);
      }
      for (const duplicate of login?.duplicates ?? []) {
        if (!Object.hasOwn(observed.all, duplicate)) this.changed(duplicate, revision(undefined));
      }
    } catch { /* The acknowledged save is durable even if its credential is no longer readable. */ }
  }

  private changed(key: string, seen: string) {
    const binding = this.bind(key, seen);
    void send({ v: "1", type: "auth", provider: provider(key), account: key, binding });
    return binding;
  }

  // Never open an exchange for a detached hook. A result it already received
  // may replace exactly the OAuth row observed when this request selected it.
  private async finishRotation(
    active: Scope,
    id: string,
    index: number | undefined,
    body: object | undefined,
    pending: Promise<void>,
    markLost: () => void,
  ) {
    const { key, original } = active;
    let saved = false, replacedRefresh = false;
    try {
      if (this.retired || index === undefined || active.owner !== this || !original || !active.binding || !body ||
          active.readonly || (id !== key && id !== provider(key))) throw new Refusal("invalid_state");
      const copy = copyAuth(body)!;
      await pending;
      const prepare = () => {
        const all = readAuth(), prior = object(own(all, key));
        if (this.retired || active.saved || this.signInOf(key) !== active.signIn ||
            this.bindings.get(key)?.id !== original.binding || revision(prior) !== original.seen ||
            prior.type !== "oauth" || copy.type !== "oauth" || prior.accountId !== copy.accountId || prior.email !== copy.email ||
            prior.uid !== copy.uid ||
            object(prior.metadata).email !== object(copy.metadata).email ||
            object(prior.metadata).accountId !== object(copy.metadata).accountId ||
            object(prior.metadata).uid !== object(copy.metadata).uid) throw new Refusal("account_changed");
        const present = (x: unknown) => typeof x === "string" && x.trim().length > 0;
        const changed = (field: string) => present(copy[field]) && prior[field] !== copy[field];
        for (const field of ["refresh", "access"]) {
          if (present(prior[field]) && !present(copy[field])) throw new Refusal("invalid_state");
        }
        if (!changed("refresh") && !changed("access")) throw new Refusal("invalid_state");
        // A short-lived access token can be requested again with the old refresh.
        replacedRefresh = present(prior.refresh) && changed("refresh");
        const observed = followAuth(key, original.version);
        if (!observed) throw new Refusal("account_changed");
        const stored = seatBody(copy, prior);
        return { stored, change: { ...authChange(all, { key, body: stored }), observed } };
      };
      for (let attempt = 0; attempt < 2; attempt++) {
        const { stored, change } = prepare();
        try {
          await commitAuth("late", change, { binding: active.binding, owner: index });
          saved = true;
          active.saved = true;
          this.saved(key, stored);
          return;
        } catch (error) {
          if (attempt === 0 && !this.retired && error instanceof Refusal &&
              (error.code === "auth_busy" || error.code === "account_changed")) {
            await new Promise(resolve => setTimeout(resolve, 0));
            continue;
          }
          throw error;
        }
      }
    } catch (error) {
      if (replacedRefresh && original && !this.retired) markLost();
      throw error;
    } finally { lateDiagnostic(saved); }
  }

  private async reportLost(active: Scope, key: string, original: NonNullable<Scope["original"]>) {
    const limit = performance.now() + 15_000;
    while (active.authWrites) {
      const remain = limit - performance.now();
      if (remain <= 0) break;
      const tail = active.authWrites;
      let timer: ReturnType<typeof setTimeout>;
      const done = await Promise.race([
        tail.then(() => true, () => true),
        new Promise<boolean>(resolve => { timer = setTimeout(() => resolve(false), remain); }),
      ]);
      clearTimeout(timer!);
      if (!done) break;
    }
    if (this.retired || active.saved || active.expired || this.signInOf(key) !== active.signIn) return;
    active.expired = true;
    this.lostRotation(key, original);
  }

  private lostRotation(key: string, original: NonNullable<Scope["original"]>) {
    if (this.retired) return;
    try {
      const { all, version } = observeAuth();
      if (!sameVersion(version, followAuth(key, original.version)) || revision(own(all, key)) !== original.seen) return;
      const proof = this.proof(key, original.binding, original.seat, original.version);
      if (proof) this.tell(key, original.binding, "expired", proof);
    } catch { /* Without evidence the current login must remain untouched. */ }
  }

  private enqueueWrite(active: Scope) {
    const priorWrite = active.authWrites ?? Promise.resolve();
    const ownWrite = Promise.withResolvers<void>();
    // Preserve priorWrite in the queue tail even if this write fails fast.
    const tail = priorWrite.then(() => ownWrite.promise, () => ownWrite.promise);
    active.authWrites = tail;
    const finish = () => {
      ownWrite.resolve();
      void tail.finally(() => { if (active.authWrites === tail) delete active.authWrites; });
    };
    return { priorWrite, finish };
  }

  async change(id: string, body?: object, renewal?: Renewal, index?: number) {
    const active = scope.getStore();
    if (!active) throw new Refusal("invalid_state");
    const { key } = active;
    if (!renewal && endedAuth()) {
      const { priorWrite, finish } = this.enqueueWrite(active);
      let lost = false;
      try {
        return await this.finishRotation(active, id, index, body, priorWrite, () => { lost = true; });
      } finally {
        finish();
        if (lost && active.original) await this.reportLost(active, key, active.original);
      }
    }
    if (active.readonly || active.owner !== this || this.signInOf(key) !== active.signIn ||
        (id !== key && id !== provider(key))) throw new Refusal("account_changed");
    const copy = copyAuth(body);
    const reservation = renewal?.reservation ?? reserveAuth(key, active.binding, this.lifetime, active.signal);
    const { priorWrite, finish } = this.enqueueWrite(active);
    let lost = false;
    try {
      // Request admission while the call is live. Even a denied operation
      // stays behind its predecessor so a third update cannot overtake it.
      try { if (!renewal) await reservation.confirm(); }
      catch (error) {
        // The parent enqueues Abort before denying a reservation for a discarded
        // call, or may deny just past the call deadline before Abort arrives.
        // Wait for the call to finish, then allow only one unadmitted late save.
        if (!renewal && error instanceof Refusal && error.code === "cancelled") {
          if (reservation.denied && await waitEndedAuth()) {
            return await this.finishRotation(active, id, index, copy, priorWrite, () => { lost = true; });
          }
          lateDiagnostic(false);
        }
        throw error;
      } finally { await priorWrite; }
      const all = readAuth(), prior = own(all, key), seen = active.seen;
      if (this.signInOf(key) !== active.signIn || revision(prior) !== seen ||
          (renewal && (renewal.seen !== seen || renewal.signIn !== active.signIn || !copy))) throw new Refusal("account_changed");
      const stored = copy && seatBody(copy, prior);
      if (renewal) await this.commitRenewal(key, renewal, stored);
      else await commitAuth("set", authChange(all, { key, body: stored }), { reservation });
      const next = revision(stored);
      active.seen = next;
      if (seen !== next) {
        active.saved = true;
        this.saved(key, stored);
      }
    } finally {
      finish();
      if (!renewal) await reservation.release();
      if (lost && active.original) await this.reportLost(active, key, active.original);
    }
  }

  async select(key: string, hook: Refresh, signal: AbortSignal, spec: string, expected?: string) {
    const before = read(key);
    const seen = revision(before);
    const beganSignIn = this.signInOf(key);
    const prior = this.bindings.get(key);
    if (!before || !permitsPackage(before, spec) ||
        (expected !== undefined && (prior?.id !== expected || prior.seen !== seen))) throw new Refusal("account_changed");
    const status = await scope.run({ key, seen, signIn: beganSignIn, readonly: true },
      () => this.refreshes.fresh(key, hook, signal, expected, seen));
    signal.throwIfAborted();
    if (status === "failed") throw new Refusal("interrupted");
    const signIn = this.signInOf(key);
    if (expected !== undefined && signIn !== beganSignIn) throw new Refusal("account_changed");
    const observed = observeAuth(), current = own(observed.all, key), after = revision(current);
    if (!current || !permitsPackage(current, spec) || (expected !== undefined && after !== seen &&
        (status !== "renewed" || this.bindings.get(key)?.seen !== after))) throw new Refusal("account_changed");
    const binding = this.observedBinding(key, after), seat = seatRef(provider(key), current);
    const original = observed.version && { seen: after, version: observed.version, binding, seat };
    const selected: Scope = { key, seen: after, signIn, binding: expected, owner: this, lifetime: this.lifetime, signal, original };
    const checked = () => {
      const auth = read(key);
      // A cached loader may call get again after client.auth.set on this
      // request. Follow that request only, never another slot or revision.
      const active = scope.getStore();
      const same = active?.key === key && !active.readonly;
      const expectedSeen = same ? active.seen : selected.seen;
      const expectedSignIn = same ? active.signIn : selected.signIn;
      if (this.signInOf(key) !== expectedSignIn || revision(auth) !== expectedSeen) throw new Refusal("account_changed");
      return auth;
    };
    const get = async () => {
      const auth = checked();
      return auth && forHook(auth);
    };
    // Only the host can attest a rotation performed by this selection. In
    // particular, neither a plugin's return value nor a matching label suffices.
    const checkinRotation = (): { rotatedBinding?: string } => {
      const row = checked(), latest = this.bindings.get(key);
      if (!row || !latest || latest.seen !== selected.seen || this.signInOf(key) !== signIn) {
        throw new Refusal("account_changed");
      }
      if (latest.id === expected) return {};
      const old = object(before), next = object(row);
      if (!(status === "renewed" && seen !== after || selected.saved) ||
          old.type !== "oauth" || next.type !== "oauth" || !permitsPackage(row, spec) ||
          seatRef(provider(key), before) !== seatRef(provider(key), row) ||
          old.uid !== next.uid || old.realUserID !== next.realUserID ||
          (old.accountId ?? object(old.metadata).email ?? old.email) !==
          (next.accountId ?? object(next.metadata).email ?? next.email)) throw new Refusal("account_changed");
      return { rotatedBinding: latest.id };
    };
    const checkin = (hook: unknown, loader: unknown) => checkinBinding(spec, key, checked(), hook, loader);
    const proof = () => this.proof(key, binding, seat, observed.version);
    const finishProof = (captured: SignInProof) => {
      if (this.bindings.get(key)?.id !== binding) return;
      const version = continuingAuth(key, captured.version);
      if (version) return { ...captured, version };
    };
    const notice = (said: SignIn, captured: SignInProof) => {
      const finished = finishProof(captured);
      if (finished) this.tell(key, binding, said, finished);
    };
    return { key, get, binding, seat, proof, finishProof, notice, checkin, checkinRotation, ...identity(current),
      run: <T>(fn: () => T) => scope.run(selected, fn) };
  }
}
