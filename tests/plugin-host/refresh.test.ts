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
  const lifetime = new Renewals(async count => { events.push(count); });
  const host = () => new Refreshes({ file,
    read: key => slots.get(key),
    observe: key => ({ row: slots.get(key), version }),
    continuing: (_, began) => began,
    async commit(key, { seen, owns }, body) {
      if (!owns() || revision(slots.get(key)) !== seen) return { saved: false };
      if (body) { slots.set(key, body); events.push("saved"); }
      return { saved: true, version };
    },
    notify(key, result) { events.push(`${key}:${result}`); },
  }, lifetime);
  return { dir, file, events, slots, lifetime, host,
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
