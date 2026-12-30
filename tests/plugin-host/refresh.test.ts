import { expect, test } from "bun:test";
import { createHash } from "node:crypto";
import { existsSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { resolve } from "node:path";
import { Renewals } from "../../plugin-host/src/lifetime.ts";
import { due, Refreshes, revision } from "../../plugin-host/src/refresh.ts";
import { lockRenew } from "../../plugin-host/src/renew-lock.ts";

const slot = "local#b";
const stored = { type: "oauth", access: "old", refresh: "fake", expires: 1, uid: "abc", extra: { value: 7 } };
const rotated = { access: "new", expires: Date.now() + 3_600_000, type: "api" };
const live = new AbortController().signal;
const version = { modified: "1", size: 1, inode: "1" };

function fixture() {
  const dir = mkdtempSync(resolve(tmpdir(), "renewal-"));
  const file = resolve(dir, "plugin-auth.json");
  const events: (number | string)[] = [];
  const slots = new Map<string, unknown>([[slot, structuredClone(stored)]]);
  const signIns = new Map<string, number>();
  const lifetime = new Renewals(async count => { events.push(count); });
  const reservations: { key: string; binding?: string }[] = [];
  let ticket = 0;
  const host = () => new Refreshes({ file,
    read: key => slots.get(key),
    signIn: (key: string) => signIns.get(key) ?? 0,
    observe: key => ({ row: slots.get(key), version }),
    continuing: (_, began) => began,
    reserve(key, binding) {
      reservations.push({ key, binding });
      return { id: 1, ticket: ++ticket, key, binding, confirm: async () => {}, release: lifetime.begin() };
    },
    async commit(key, { seen, owns }, body) {
      if (!owns() || revision(slots.get(key)) !== seen) return { saved: false };
      if (body) { slots.set(key, body); events.push("saved"); }
      return { saved: true, version };
    },
    notify(key, result) { events.push(`${key}:${result}`); },
  });
  const bump = (key: string) => signIns.set(key, (signIns.get(key) ?? 0) + 1);
  return { dir, file, events, reservations, slots, signIns, bump, lifetime, host,
    [Symbol.dispose]() { rmSync(dir, { recursive: true, force: true, maxRetries: 10 }); } };
}

test("lead is clamped and only OAuth with a positive expiry and a hook is renewable", () => {
  const hook = { refresh() {} };
  expect(due({}, stored)).toBe(false);
  expect(due(hook, { ...stored, type: "api" })).toBe(false);
  for (const expires of [undefined, 0, -1, "NaN", Infinity]) expect(due(hook, { ...stored, expires })).toBe(false);
  const soon = { ...stored, expires: Date.now() + 200_000 };
  expect(due(hook, soon)).toBe(true);
  expect(due({ ...hook, refreshLead: 0 }, soon)).toBe(false);
  expect(due({ ...hook, refreshLead: -1 }, soon)).toBe(true);
  expect(due({ ...hook, refreshLead: 1e10 }, { ...stored, expires: Date.now() + 90_000_000 })).toBe(false);
});

test("0.1.x marker excludes another owner, stale takeover and late release preserve the replacement", async () => {
  using f = fixture();
  const path = `${f.file}.renew-${createHash("sha256").update(slot).digest("hex").slice(0, 16)}.lock`;
  const first = await lockRenew(f.file, slot);
  const original = readFileSync(path, "utf8");
  expect(JSON.parse(original).pid).toBe(process.pid);
  expect(JSON.parse(original).n).toBeTruthy();
  const other = await lockRenew(f.file, "local");
  other.release();
  const next = lockRenew(f.file, slot);
  await Bun.sleep(25);
  expect(readFileSync(path, "utf8")).toBe(original);
  writeFileSync(path, JSON.stringify({ pid: process.pid, at: Date.now() - 61000, n: "stale" }));
  const second = await next;
  expect(first.owns()).toBe(false);
  expect(second.owns()).toBe(true);
  first.release();
  expect(existsSync(path)).toBe(true);
  second.release();
  expect(existsSync(path)).toBe(false);
});

test("a waiting login rechecks cancellation before taking a released renewal marker", async () => {
  using f = fixture();
  const first = await lockRenew(f.file, slot);
  const retired = new Error("login retired");
  let live = true;
  let checked = false;
  const waiting = lockRenew(f.file, slot, () => {
    if (!live) throw retired;
    checked = true;
  });
  // The first attempt found the occupied marker. Retire the login before
  // the next attempt, then release the marker so even a broken waiter exits.
  live = false;
  first.release();
  await expect(waiting).rejects.toBe(retired);
  expect(checked).toBe(true);
  expect(readdirSync(f.dir)).toEqual([]);
});

test("one exchange per slot across waiters and hosts, late save precedes shutdown", async () => {
  using f = fixture();
  const started = Promise.withResolvers<void>(), finish = Promise.withResolvers<void>();
  const first = f.host(), second = f.host();
  let exchanges = 0;
  const hook = { async refresh(copy: Record<string, unknown>, id: string) {
    exchanges++;
    if (id !== "local") throw new Error("bad provider");
    (copy.extra as {value: number}).value = 9;
    started.resolve();
    await finish.promise;
    return rotated;
  } };
  const detached = first.fresh(slot, hook, AbortSignal.timeout(30));
  await started.promise;
  const shared = first.fresh(slot, hook, live);
  const peer = second.fresh(slot, hook, live);
  expect(await detached).toBe("waiting");
  expect(f.events).toEqual([1, 2]);
  expect(f.slots.get(slot)).toEqual(stored);
  f.slots.set("local", { key: "other" });
  const shutdown = f.lifetime.close();
  finish.resolve();
  expect(await shared).toBe("renewed");
  expect(await peer).toBe("changed");
  await shutdown;
  expect(exchanges).toBe(1);
  expect(f.events).toEqual([1, 2, "saved", "local#b:renewed", 1, 0]);
  expect(f.slots.get(slot)).toEqual({ ...stored, ...rotated, type: "oauth" });
  expect(f.slots.get("local")).toEqual({ key: "other" });
  expect(readdirSync(f.dir)).toEqual([]);
});

test("refresh checks the selected row separately from the call binding", async () => {
  using f = fixture();
  const host = f.host();
  const selected = { ...stored, __moepiePackage: "original" };
  const replacement = { ...stored, __moepiePackage: "other" };
  const seen = revision(selected);
  let exchanges = 0;
  const hook = { refresh() { exchanges++; return rotated; } };
  f.slots.set(slot, replacement);
  expect(await host.fresh(slot, hook, live, "call-binding", seen)).toBe("changed");
  expect(exchanges).toBe(0);
  expect(f.events).toEqual([]);
  expect(f.reservations).toEqual([]);
  expect(f.slots.get(slot)).toEqual(replacement);
  f.slots.set(slot, selected);
  expect(await host.fresh(slot, hook, live, "call-binding", seen)).toBe("renewed");
  expect(f.reservations).toEqual([{ key: slot, binding: "call-binding" }]);
  expect(exchanges).toBe(1);
  expect(f.slots.get(slot)).toEqual({ ...selected, ...rotated, type: "oauth" });
});

test("deletion, another UID or a new login wins over a late rotation or refusal", async () => {
  for (const replacement of [undefined, { ...stored, uid: "other" }, { ...stored, access: "another" }]) {
    for (const refuse of [true, false]) {
      using f = fixture();
      const result = await f.host().fresh(slot, { refresh() {
        if (replacement) f.slots.set(slot, replacement);
        else f.slots.delete(slot);
        if (refuse) throw Object.assign(new Error("fixture-private"), { signIn: "expired" });
        return rotated;
      } }, live);
      expect(result).toBe("changed");
      expect(f.events).toEqual([1, 0]);
      expect(f.slots.get(slot)).toEqual(replacement);
      expect(readdirSync(f.dir)).toEqual([]);
    }
  }
});

test("every waiter receives the same sanitized failure and a new login clears suppression", async () => {
  for (const result of ["expired", "temporary"] as const) {
    using f = fixture();
    const host = f.host();
    let calls = 0;
    const hook = { refresh() { calls++; throw Object.assign(new Error("fixture-private"), { signIn: result }); } };
    expect(await Promise.all([host.fresh(slot, hook, live), host.fresh(slot, hook, live)])).toEqual([result, result]);
    expect(await host.fresh(slot, hook, live)).toBe(result);
    expect(calls).toBe(1);
    expect(f.events).toEqual(result === "expired" ? [1, "local#b:expired", 0] : [1, 0]);
    f.slots.set(slot, { ...stored, access: "changed" });
    expect(await host.fresh(slot, hook, live)).toBe(result);
    expect(calls).toBe(2);
    expect(readdirSync(f.dir)).toEqual([]);
  }
});

test("same-byte signIn bump invalidates cached expired, temporary, and unsaved failures and in-flight exchanges", async () => {
  // 1. expired and temporary caches are cleared on signIn bump even when bytes & version are unchanged
  for (const result of ["expired", "temporary"] as const) {
    using f = fixture();
    const host = f.host();
    let calls = 0;
    const hook = { refresh() { calls++; throw Object.assign(new Error("fixture-private"), { signIn: result }); } };
    expect(await host.fresh(slot, hook, live)).toBe(result);
    expect(await host.fresh(slot, hook, live)).toBe(result);
    expect(calls).toBe(1);
    f.bump(slot);
    expect(await host.fresh(slot, hook, live)).toBe(result);
    expect(calls).toBe(2);
  }
  // 2. unsaved failure (including version: undefined) is cleared on signIn bump
  {
    using f = fixture();
    let failCommit = true;
    let calls = 0;
    const host = new Refreshes({
      file: f.file,
      read: key => f.slots.get(key),
      signIn: (key: string) => f.signIns.get(key) ?? 0,
      observe: key => ({ row: f.slots.get(key), version: undefined }),
      continuing: (_, began) => began,
      reserve: (key, binding) => ({ id: 1, ticket: 1, key, binding, confirm: async () => {}, release: f.lifetime.begin() }),
      async commit(key, { seen, owns }, body) {
        if (failCommit) throw new Error("disk boom");
        if (!owns() || revision(f.slots.get(key)) !== seen) return { saved: false };
        if (body) f.slots.set(key, body);
        return { saved: true, version };
      },
      notify(key, result) { f.events.push(`${key}:${result}`); },
    });
    const hook = { refresh() { calls++; return rotated; } };
    await expect(host.fresh(slot, hook, live)).rejects.toThrow();
    await expect(host.fresh(slot, hook, live)).rejects.toThrow();
    expect(calls).toBe(1);
    failCommit = false;
    f.bump(slot);
    expect(await host.fresh(slot, hook, live)).toBe("renewed");
    expect(calls).toBe(2);
  }
  // 3. in-flight exchange returns "changed" on same-seat signIn bump (both success & expired), without saving or notifying
  for (const refuse of [false, true]) {
    using f = fixture();
    const host = f.host();
    const result = await host.fresh(slot, {
      refresh() {
        f.bump(slot);
        if (refuse) throw Object.assign(new Error("fixture-private"), { signIn: "expired" });
        return rotated;
      },
    }, live);
    expect(result).toBe("changed");
    expect(f.slots.get(slot)).toEqual(stored);
    expect(f.events).toEqual([1, 0]);
  }
  // 4. bumping an unrelated seat does not invalidate this seat's in-flight exchange
  {
    using f = fixture();
    const host = f.host();
    const result = await host.fresh(slot, {
      refresh() {
        f.bump("local");
        return rotated;
      },
    }, live);
    expect(result).toBe("renewed");
    expect(f.slots.get(slot)).toEqual({ ...stored, ...rotated, type: "oauth" });
  }
});

test("new signIn generation runs its own renewal while stale generation flight is still pending", async () => {
  using f = fixture();
  let reserveCalls = 0;
  const oldConfirmStarted = Promise.withResolvers<void>();
  const releaseOldConfirm = Promise.withResolvers<void>();
  const host = new Refreshes({
    file: f.file,
    read: key => f.slots.get(key),
    signIn: (key: string) => f.signIns.get(key) ?? 0,
    observe: key => ({ row: f.slots.get(key), version }),
    continuing: (_, began) => began,
    reserve(key, binding) {
      const n = ++reserveCalls;
      const release = f.lifetime.begin();
      return {
        id: n,
        ticket: n,
        key,
        binding,
        async confirm() {
          if (n === 1) {
            oldConfirmStarted.resolve();
            await releaseOldConfirm.promise;
          }
        },
        release,
      };
    },
    async commit(key, { seen, owns }, body) {
      if (!owns() || revision(f.slots.get(key)) !== seen) return { saved: false };
      if (body) { f.slots.set(key, body); f.events.push("saved"); }
      return { saved: true, version };
    },
    notify(key, result) { f.events.push(`${key}:${result}`); },
  });
  let oldCalls = 0, newCalls = 0;
  const oldHook = { refresh() { oldCalls++; return rotated; } };
  const newHook = { refresh() { newCalls++; return rotated; } };
  const loginLock = await lockRenew(f.file, slot);
  const oldPromise = host.fresh(slot, oldHook, live, "old-binding");
  f.bump(slot);
  loginLock.release();
  await oldConfirmStarted.promise;
  // Start the new generation request while the stale generation flight is still pending.
  const newPromise = host.fresh(slot, newHook, live, "new-binding");
  await Bun.sleep(15);
  releaseOldConfirm.resolve();
  expect(await oldPromise).toBe("changed");
  expect(await newPromise).toBe("renewed");
  expect(oldCalls).toBe(0);
  expect(newCalls).toBe(1);
  expect(f.events.some(e => e === `${slot}:expired`)).toBe(false);
  expect(f.events).toContain(`${slot}:renewed`);
  expect(f.slots.get(slot)).toEqual({ ...stored, ...rotated, type: "oauth" });
  expect(readdirSync(f.dir)).toEqual([]);
});

test("stale generation cleanup preserves new generation flight so a second same-generation waiter coalesces", async () => {
  using f = fixture();
  let reserveCalls = 0;
  const oldConfirmStarted = Promise.withResolvers<void>();
  const releaseOldConfirm = Promise.withResolvers<void>();
  const newHookStarted = Promise.withResolvers<void>();
  const releaseNewHook = Promise.withResolvers<void>();
  const host = new Refreshes({
    file: f.file,
    read: key => f.slots.get(key),
    signIn: (key: string) => f.signIns.get(key) ?? 0,
    observe: key => ({ row: f.slots.get(key), version }),
    continuing: (_, began) => began,
    reserve(key, binding) {
      const n = ++reserveCalls;
      const release = f.lifetime.begin();
      return {
        id: n,
        ticket: n,
        key,
        binding,
        async confirm() {
          if (n === 1) {
            oldConfirmStarted.resolve();
            await releaseOldConfirm.promise;
          }
        },
        release,
      };
    },
    async commit(key, { seen, owns }, body) {
      if (!owns() || revision(f.slots.get(key)) !== seen) return { saved: false };
      if (body) { f.slots.set(key, body); f.events.push("saved"); }
      return { saved: true, version };
    },
    notify(key, result) { f.events.push(`${key}:${result}`); },
  });
  let oldCalls = 0, newCalls = 0;
  const oldHook = { refresh() { oldCalls++; return rotated; } };
  const newHook = {
    async refresh() {
      newCalls++;
      newHookStarted.resolve();
      await releaseNewHook.promise;
      return rotated;
    },
  };
  const loginLock = await lockRenew(f.file, slot);
  const oldPromise = host.fresh(slot, oldHook, live, "old-binding");
  f.bump(slot);
  loginLock.release();
  await oldConfirmStarted.promise;
  // First new-generation request registers its own flight while old flight is pending.
  const newFirst = host.fresh(slot, newHook, live, "new-binding");
  await Bun.sleep(15);
  // Let old generation finish completely (including finally cleanup).
  releaseOldConfirm.resolve();
  expect(await oldPromise).toBe("changed");
  const raced = await Promise.race([
    newHookStarted.promise.then(() => "started" as const),
    newFirst.then(r => `ended:${r}` as const),
  ]);
  expect(raced).toBe("started");
  // Second request of the same new generation arrives after old flight cleanup;
  // it must coalesce into newFirst instead of triggering a second renewal.
  const newSecond = host.fresh(slot, newHook, live, "new-binding");
  await Bun.sleep(15);
  releaseNewHook.resolve();
  expect(await newFirst).toBe("renewed");
  expect(await newSecond).toBe("renewed");
  expect(oldCalls).toBe(0);
  expect(newCalls).toBe(1);
  expect(reserveCalls).toBe(2);
  expect(f.events.some(e => e === `${slot}:expired`)).toBe(false);
  expect(f.slots.get(slot)).toEqual({ ...stored, ...rotated, type: "oauth" });
  expect(readdirSync(f.dir)).toEqual([]);
});

test("stale generation failure cannot write, overwrite, or clear a newer generation failure record", async () => {
  for (const mode of ["expired", "unsaved"] as const) {
    using f = fixture();
    const markerPath = `${f.file}.renew-${createHash("sha256").update(slot).digest("hex").slice(0, 16)}.lock`;
    const oldInside = Promise.withResolvers<void>();
    const releaseOld = Promise.withResolvers<void>();
    let commitCount = 0;
    const host = new Refreshes({
      file: f.file,
      read: key => f.slots.get(key),
      signIn: (key: string) => f.signIns.get(key) ?? 0,
      observe: key => ({ row: f.slots.get(key), version }),
      continuing: (_, began) => began,
      reserve: (key, binding) => ({ id: 1, ticket: 1, key, binding, confirm: async () => {}, release: f.lifetime.begin() }),
      async commit(key, { seen, owns }, body) {
        commitCount++;
        if (mode === "unsaved" && body) {
          oldInside.resolve();
          await releaseOld.promise;
          throw new Error("stale disk boom");
        }
        if (!owns() || revision(f.slots.get(key)) !== seen) return { saved: false };
        if (body) { f.slots.set(key, body); f.events.push("saved"); }
        return { saved: true, version };
      },
      notify(key, result) { f.events.push(`${key}:${result}`); },
    });
    const oldHook = {
      async refresh() {
        if (mode === "expired") {
          oldInside.resolve();
          await releaseOld.promise;
          throw Object.assign(new Error("stale-expired"), { signIn: "expired" });
        }
        return rotated;
      },
    };
    let newCalls = 0;
    const newHook = {
      refresh() {
        newCalls++;
        throw Object.assign(new Error("new-temporary"), { signIn: "temporary" });
      },
    };
    const oldPromise = host.fresh(slot, oldHook, live, "old-binding");
    await oldInside.promise;
    // Age the stale marker so the newer generation can take the renewal lock.
    writeFileSync(markerPath, JSON.stringify({ pid: process.pid, at: Date.now() - 61_000, n: "stale" }));
    f.bump(slot);
    // New generation records a temporary failure.
    expect(await host.fresh(slot, newHook, live, "new-binding")).toBe("temporary");
    expect(newCalls).toBe(1);
    // Now release the stale generation to fail; it must not overwrite or clear the new failure record.
    releaseOld.resolve();
    if (mode === "expired") {
      expect(await oldPromise).toBe("changed");
    } else {
      await expect(oldPromise).rejects.toThrow("interrupted");
    }
    expect(f.events.some(e => e === `${slot}:expired`)).toBe(false);
    // A subsequent call in the new generation must still hit its cached temporary failure.
    expect(await host.fresh(slot, newHook, live, "new-binding")).toBe("temporary");
    expect(newCalls).toBe(1);
    expect(commitCount).toBeGreaterThanOrEqual(1);
    expect(readdirSync(f.dir)).toEqual([]);
  }
});
