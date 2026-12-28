import { AsyncLocalStorage } from "node:async_hooks";
import { authFile, changeAuth, editAuthWhenReady, readAuth } from "./auth.ts";
import type { Renewals } from "./lifetime.ts";
import { send } from "./pipes.ts";
import { object, text } from "./projection.ts";
import { forHook, seatBody, seatRef } from "./seat.ts";
import { lockRenew } from "./renew-lock.ts";
import { Refreshes, revision, type Refresh } from "./refresh.ts";
import type { ErrorCode } from "./wire.ts";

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
        const unlock = await lockRenew(authFile, key);
        try {
          const prior = checked();
          if (active.seen !== seen) throw new Refusal("account_changed");
          const next = await decide(prior);
          // A rotation already dispatched may finish after cancellation. The
          // revision check in change still protects a new login or removal.
          if (active.seen !== seen) throw new Refusal("account_changed");
          if (next !== undefined) await scope.run(active, () => owner.change(id, next, seen));
        } finally { unlock(); }
      } finally { await saved(); }
    },
    async remove() { checked(); await scope.run(active, () => owner.change(id)); },
  };
}

export class Accounts {
  private readonly bindings = new Map<string, Binding>();
  private readonly refreshes: Refreshes;
  constructor(private readonly lifetime: Renewals, private readonly invalidate?: (key: string) => void) {
    this.refreshes = new Refreshes({ file: authFile, read,
      // An admitted renewal may save after its request detaches. Only the
      // slot revision under the write lock can supersede that save.
      commit: (key, seen, body) => editAuthWhenReady(() => undefined, all => {
        if (revision(own(all, key)) !== seen) return { result: false };
        return body ? { id: key, body, result: true } : { result: true };
      }),
      notify: (key, said, seen, next) => {
        const current = this.bind(key, seen);
        if (next) this.changed(key, next);
        void send({ v: "1", type: "signIn", provider: provider(key), account: key, binding: current, said });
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

  inspect(key: string, value: unknown) {
    return { key, binding: this.bind(key, revision(value)), seat: seatRef(provider(key), value), ...identity(value) };
  }

  check(key: string, binding: string, value: unknown) {
    const prior = this.bindings.get(key);
    if (!value || !binding || prior?.id !== binding || prior.seen !== revision(value)) throw new Refusal("account_changed");
  }

  changed(key: string, seen: string) {
    const binding = this.bind(key, seen);
    void send({ v: "1", type: "auth", provider: provider(key), account: key, binding });
  }

  async change(id: string, body?: object, renewalSeen?: string) {
    const active = scope.getStore();
    if (!active) return changeAuth(id, body);
    const { key } = active;
    if (active.readonly || (id !== key && id !== provider(key))) throw new Refusal("account_changed");
    const copy = body && JSON.parse(JSON.stringify(body));
    if (body && (!copy || typeof copy !== "object")) throw new Refusal("invalid_request");
    const saved = renewalSeen === undefined ? this.lifetime.begin() : undefined;
    const priorWrite = active.authWrites, currentWrite = Promise.withResolvers<void>();
    active.authWrites = currentWrite.promise;
    try {
      await priorWrite;
      const next = await editAuthWhenReady(() => undefined, all => {
        const prior = own(all, key);
        const seen = active.seen;
        if ((renewalSeen !== undefined && renewalSeen !== seen) || revision(prior) !== seen) return { result: undefined };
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

  async select(key: string, hook: Refresh, signal: AbortSignal, expected?: string) {
    const before = read(key);
    const seen = revision(before);
    const prior = this.bindings.get(key);
    if (!before || (expected !== undefined && (prior?.id !== expected || prior.seen !== seen))) throw new Refusal("account_changed");
    const status = await scope.run({ key, seen, readonly: true }, () => this.refreshes.fresh(key, hook, signal));
    signal.throwIfAborted();
    if (status === "failed") throw new Refusal("interrupted");
    const current = read(key), after = revision(current);
    if (!current || (expected !== undefined && after !== seen &&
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
    return { key, get, binding: this.bind(key, after), seat: seatRef(provider(key), current), ...identity(current),
      run: <T>(fn: () => T) => scope.run(selected, fn) };
  }
}
