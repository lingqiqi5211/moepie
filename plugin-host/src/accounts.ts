import { AsyncLocalStorage } from "node:async_hooks";
import { authFile, changeAuth, continuingAuth, editAuthWhenReady, followAuth, observeAuth, readAuth } from "./auth.ts";
import type { Renewals } from "./lifetime.ts";
import { send } from "./pipes.ts";
import { object, text } from "./projection.ts";
import { forHook, permitsPackage, seatBody, seatRef } from "./seat.ts";
import { lockRenew } from "./renew-lock.ts";
import { Refreshes, revision, type Refresh } from "./refresh.ts";
import type { AuthVersion, ErrorCode, SignIn, SignInProof } from "./wire.ts";

export class Refusal extends Error {
  constructor(readonly code: ErrorCode) { super(code); }
}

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

type Scope = { key: string; seen: string; readonly?: boolean; signal?: AbortSignal; lifetime?: Renewals; owner?: Accounts;
  authWrites?: Promise<void>;
};
type Binding = { seen: string; id: string };
const scope = new AsyncLocalStorage<Scope>();

export function account(id: string) {
  const current = scope.getStore();
  return current && provider(current.key) === id ? current.key : id;
}

export function signingIn<T>(key: string, hook: () => T) {
  // The successful return value is staged. Neither a hook nor one of its
  // detached timers can save anything before the revision check.
  return scope.run({ key, seen: "", readonly: true }, hook);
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
    if (!row || revision(row) !== active!.seen) throw new Refusal("account_changed");
    return forHook(row);
  }
  return { key, signal: active.signal, revision: () => active.seen,
    read: checked, close() { live = false; },
    async modify(decide: (prior: Record<string, unknown>) => Promise<object | undefined>) {
      checked();
      const seen = active.seen, saved = lifetime.begin();
      try {
        const lock = await lockRenew(authFile, key);
        try {
          const prior = checked();
          if (active.seen !== seen) throw new Refusal("account_changed");
          const next = await decide(prior);
          // A rotation already dispatched may finish after cancellation. The
          // revision check in change still protects a new login or removal.
          if (active.seen !== seen || !lock.owns()) throw new Refusal("account_changed");
          if (next !== undefined) await scope.run(active, () => owner.change(id, next, { seen, owns: lock.owns }));
        } finally { lock.release(); }
      } finally { await saved(); }
    },
    async remove() { checked(); await scope.run(active, () => owner.change(id)); },
  };
}

export class Accounts {
  private readonly bindings = new Map<string, Binding>();
  private readonly refreshes: Refreshes;
  private order = 0;
  constructor(private readonly lifetime: Renewals, private readonly invalidate?: (key: string) => void) {
    this.refreshes = new Refreshes({ file: authFile, read, continuing: continuingAuth,
      observe: key => {
        const { all, version } = observeAuth();
        return { row: own(all, key), version };
      },
      commit: (key, { seen, began, owns }, body) => editAuthWhenReady(() => undefined, all => {
        if (!owns() || revision(own(all, key)) !== seen) return { result: { saved: false } };
        if (!body) {
          const version = began && continuingAuth(key, began);
          return { result: { saved: !!version, version } };
        }
        // An unrelated slot may have rotated while this one held its lock.
        // Keep both writes and attest to the newly saved credential revision.
        const result: { saved: boolean; version?: AuthVersion } = { saved: true };
        return { id: key, body, result, saved: (next: AuthVersion | undefined) => { result.version = next; } };
      }),
      notify: (key, said, seen, next, version) => {
        const current = next ?? seen;
        try {
          const observed = observeAuth(), row = own(observed.all, key);
          if (revision(row) !== current) return;
          if (next) this.changed(key, next);
          const binding = this.bind(key, current);
          const proof = this.proof(key, binding, seatRef(provider(key), row), version);
          this.tell(key, binding, said, proof);
        } catch { /* The account can disappear while renewal settles. */ }
      },
    }, lifetime);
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

  reconnected(key: string, row: unknown, version?: AuthVersion) {
    this.bindings.delete(key);
    this.invalidate?.(key);
    const seen = revision(row);
    this.changed(key, seen);
    const binding = this.bind(key, seen);
    this.tell(key, binding, "renewed", this.proof(key, binding, seatRef(provider(key), row), version));
  }

  changed(key: string, seen: string) {
    const binding = this.bind(key, seen);
    void send({ v: "1", type: "auth", provider: provider(key), account: key, binding });
    return binding;
  }

  async change(id: string, body?: object, renewal?: { seen: string; owns: () => boolean }) {
    const active = scope.getStore();
    if (!active) return changeAuth(id, body);
    const { key } = active;
    if (active.readonly || (id !== key && id !== provider(key))) throw new Refusal("account_changed");
    const copy = body && JSON.parse(JSON.stringify(body));
    if (body && (!copy || typeof copy !== "object")) throw new Refusal("invalid_request");
    const saved = renewal ? undefined : this.lifetime.begin();
    const priorWrite = active.authWrites, currentWrite = Promise.withResolvers<void>();
    active.authWrites = currentWrite.promise;
    try {
      await priorWrite;
      const next = await editAuthWhenReady(() => undefined, all => {
        const prior = own(all, key);
        const seen = active.seen;
        if ((renewal && (renewal.seen !== seen || !renewal.owns())) || revision(prior) !== seen) return { result: undefined };
        const stored = copy && seatBody(copy, prior);
        return { id: key, body: stored, result: { seen, next: revision(stored) } };
      });
      if (!next) throw new Refusal("account_changed");
      active.seen = next.next;
      if (next.seen !== next.next) this.changed(key, next.next);
    } finally {
      if (active.authWrites === currentWrite.promise) delete active.authWrites;
      currentWrite.resolve();
      await saved?.();
    }
  }

  async select(key: string, hook: Refresh, signal: AbortSignal, spec: string, expected?: string) {
    const before = read(key);
    const seen = revision(before);
    const prior = this.bindings.get(key);
    if (!before || !permitsPackage(before, spec) ||
        (expected !== undefined && (prior?.id !== expected || prior.seen !== seen))) throw new Refusal("account_changed");
    const status = await scope.run({ key, seen, readonly: true }, () => this.refreshes.fresh(key, hook, signal, seen));
    signal.throwIfAborted();
    if (status === "failed") throw new Refusal("interrupted");
    const observed = observeAuth(), current = own(observed.all, key), after = revision(current);
    if (!current || !permitsPackage(current, spec) || (expected !== undefined && after !== seen &&
        (status !== "renewed" || this.bindings.get(key)?.seen !== after))) throw new Refusal("account_changed");
    const selected = { key, seen: after, owner: this, lifetime: this.lifetime, signal };
    const get = async () => {
      const auth = read(key);
      // A cached loader may call get again after client.auth.set on this
      // request. Follow that request only, never another slot or revision.
      const active = scope.getStore();
      const seen = active?.key === key && !active.readonly ? active.seen : selected.seen;
      if (revision(auth) !== seen) throw new Refusal("account_changed");
      return auth && forHook(auth);
    };
    const binding = this.observedBinding(key, after), seat = seatRef(provider(key), current);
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
    return { key, get, binding, seat, proof, finishProof, notice, ...identity(current),
      run: <T>(fn: () => T) => scope.run(selected, fn) };
  }
}
