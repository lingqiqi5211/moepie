import { AsyncLocalStorage } from "node:async_hooks";
import type { Renewals } from "./lifetime.ts";
import { frameLimit, send } from "./pipes.ts";
import type { AuthChange, AuthKind, AuthReserved, AuthResult, AuthResultVersion, AuthVersion, ErrorCode } from "./wire.ts";

export class Refusal extends Error {
  constructor(readonly code: ErrorCode) { super(code); }
}

export const authWait = 1000;
const receiptLimit = 30_000;
const deadlineGrace = 500;
const cancelGrace = 1000;
const capacity = 192;
const maxId = 0xffffffff;

const errors = {
  busy: "auth_busy", changed: "account_changed", cancelled: "cancelled", legacy: "auth_legacy",
  unsupported: "auth_unsupported", failed: "interrupted", unknown: "auth_unknown",
} as const satisfies Record<Exclude<AuthResult["status"], "ok">, ErrorCode>;

type Call = { id: number; signal: AbortSignal; index?: number; ended?: number; done: PromiseWithResolvers<void> };
const current = new AsyncLocalStorage<Call>();
const waitingEnd = new Set<() => void>();

export async function authCall<T>(frame: Omit<Call, "ended" | "done">, run: () => Promise<T>) {
  const call: Call = { ...frame, done: Promise.withResolvers<void>() };
  const finish = () => { call.ended ??= performance.now(); call.done.resolve(); };
  if (call.signal.aborted) finish();
  else call.signal.addEventListener("abort", finish, { once: true });
  try { return await current.run(call, run); }
  finally {
    finish();
    call.signal.removeEventListener("abort", finish);
  }
}

// A terminal frame can reach Rust before its stdout callback resolves.
export function endAuthCall() {
  const call = current.getStore();
  if (call) { call.ended ??= performance.now(); call.done.resolve(); }
}

export function endedAuth() {
  return current.getStore()?.ended !== undefined;
}

export async function waitEndedAuth(limit = authWait) {
  const call = current.getStore();
  if (!call || disconnected) return false;
  if (call.ended !== undefined) return true;
  const stop = Promise.withResolvers<void>();
  const wake = () => stop.resolve();
  waitingEnd.add(wake);
  const timer = setTimeout(wake, limit);
  try {
    await Promise.race([call.done.promise, stop.promise]);
  } finally {
    clearTimeout(timer);
    waitingEnd.delete(wake);
  }
  return call.ended !== undefined && !disconnected;
}

export function initAuth(index: number) {
  if (current.getStore()?.index !== index) throw new Refusal("invalid_state");
}

function validKey(key: string) {
  return key.length > 0 && key.isWellFormed() && Buffer.byteLength(key) <= 260
    && !/[\x00-\x1f\x7f]/.test(key) && /^[^#]+(?:#[^#]+)?$/.test(key);
}

function validBinding(binding?: string) {
  return binding === undefined || (binding.isWellFormed() && Buffer.byteLength(binding) <= 128
    && !/[\x00-\x1f\x7f]/.test(binding));
}

function validChange(change: AuthChange) {
  const { key, body, expected, markers } = change;
  if (!Object.hasOwn(expected, key)) return false;
  // This lower bound rejects oversized changes before encoding the envelope.
  // The writer also checks the exact UTF-8 length after JSON escaping.
  let size = Buffer.byteLength(body ?? "");
  if (size > frameLimit) return false;
  for (const [slot, prior] of Object.entries(expected)) {
    if (!validKey(slot)) return false;
    size += Buffer.byteLength(slot) + Buffer.byteLength(prior ?? "");
    if (size > frameLimit) return false;
  }
  return Object.keys(markers).every(slot => Object.hasOwn(expected, slot));
}

type Ticket = { id: number; key: string; ticket: number; binding?: string };
export type AuthReservation = Ticket & { confirm: () => Promise<void>; release: () => Promise<void>; readonly denied?: boolean };
type Reservation = Ticket & { confirm: (granted: boolean) => void; granted: boolean };
const reserved = new Map<number, Reservation>();
let ticket = 0;
let reserving = 0;
let closing = false;
let disconnected = false;

function admit() {
  const call = current.getStore();
  if (closing || !call || call.ended !== undefined || call.signal.aborted) throw new Refusal("invalid_state");
  return call;
}

export function reserveAuth(key: string, binding: string | undefined, lifetime: Renewals, signal?: AbortSignal): AuthReservation {
  const { id, index } = admit();
  if (index !== undefined || signal?.aborted) throw new Refusal("invalid_state");
  if (!validKey(key) || !validBinding(binding)) throw new Refusal("invalid_request");
  if (reserving >= capacity) throw new Refusal("auth_busy");
  const saved = lifetime.begin();
  reserving++;
  let number = 0, released = false, denied = false;
  return { id, key, binding, get ticket() { return number; }, get denied() { return denied; },
    async confirm() {
      // Waiting for another host's per-seat marker can outlast the call.
      // Request a ticket in pipe order only once that wait has ended.
      if (released || number || closing || disconnected) throw new Refusal("cancelled");
      if (signal?.aborted) { denied = true; throw new Refusal("cancelled"); }
      if (ticket === maxId) throw new Refusal("auth_busy");
      number = ++ticket;
      const data = { id, key, ticket: number, ...(binding ? { binding } : {}) };
      const ready = Promise.withResolvers<"granted" | "denied" | "timeout">();
      const entry = { ...data, confirm: (granted: boolean) => ready.resolve(granted ? "granted" : "denied"), granted: false };
      reserved.set(number, entry);
      const timer = setTimeout(() => ready.resolve("timeout"), authWait);
      try {
        void send({ v: "1", type: "reserveAuth", ...data });
        const outcome = await ready.promise;
        if (outcome === "denied" && !disconnected) denied = true;
        if (outcome !== "granted" || disconnected) throw new Refusal("cancelled");
        entry.granted = true;
      } finally { clearTimeout(timer); }
    },
    async release() {
      if (released) return;
      released = true;
      reserving--;
      if (reserved.delete(number) && !disconnected) await send({ v: "1", type: "releaseAuth", id, ticket: number });
      await saved();
    },
  };
}

export function authReserved(reply: AuthReserved) {
  const entry = reserved.get(reply.ticket);
  if (reply.ticket > ticket || (entry && entry.id !== reply.id)) throw new Error("Invalid sign-in reservation reply");
  entry?.confirm(reply.granted);
}

type Pending = { id: number; result: Promise<AuthResult>; settle: (reply: AuthResult) => void; cancel?: () => void };
const pending = new Map<number, Pending>();
let serial = 0;

export function authResult(reply: AuthResult) {
  const entry = pending.get(reply.serial);
  if (reply.serial > serial || (entry && entry.id !== reply.id)) throw new Error("Invalid sign-in save reply");
  entry?.settle(reply);
}

export function disconnectAuth() {
  disconnected = true;
  for (const wake of waitingEnd) wake();
  for (const entry of reserved.values()) entry.confirm(false);
  for (const [serial, entry] of pending) {
    entry.settle({ v: "1", method: "authResult", id: entry.id, serial, status: "unknown" });
  }
}

export async function closeAuth() {
  closing = true;
  for (const wake of waitingEnd) wake();
  for (const entry of pending.values()) entry.cancel?.();
  await Promise.all(Array.from(pending.values(), entry => entry.result));
}

type Submit = { before?: number; operationBefore?: number; binding?: string; reservation?: AuthReservation; signal?: AbortSignal; owner?: number };

function submitScope(kind: AuthKind, key: string, options: Submit) {
  const { reservation } = options;
  if (kind === "late") {
    const call = current.getStore();
    if (closing || disconnected || call?.ended === undefined || call.index !== undefined || options.owner === undefined
        || reservation || !options.binding || performance.now() - call.ended >= 15_000) throw new Refusal("invalid_state");
    return { id: call.id, index: options.owner, binding: options.binding, ticket: undefined, signal: undefined };
  }
  if (!reservation) {
    const { id, index, signal } = admit();
    if (index === undefined ? kind !== "login" && kind !== "logout" : kind !== "set") throw new Refusal("invalid_state");
    return { id, index, signal: options.signal ? AbortSignal.any([signal, options.signal]) : signal,
      binding: options.binding, ticket: undefined };
  }
  const entry = reserved.get(reservation.ticket);
  if (disconnected || !entry?.granted || entry.id !== reservation.id || entry.key !== key || kind === "login" || kind === "logout") {
    throw new Refusal("invalid_state");
  }
  return { id: entry.id, ticket: entry.ticket, binding: entry.binding, index: undefined, signal: undefined };
}

function version(value?: AuthResultVersion): AuthVersion | undefined {
  if (!value) return;
  const { modified, size, created, inode } = value;
  return { modified, size, ...(created ? { created } : { inode: inode! }) };
}

export async function saveAuth(kind: AuthKind, change: AuthChange, options: Submit = {}) {
  const { id, index, binding, ticket, signal } = submitScope(kind, change.key, options);
  if (signal?.aborted) throw new Refusal("cancelled");
  const now = Date.now();
  const operationBefore = options.operationBefore ?? Infinity;
  const before = Math.min(options.before ?? Infinity, operationBefore, now + authWait);
  if (before <= now || pending.size >= capacity || serial === maxId) throw new Refusal("auth_busy");
  if (!validBinding(binding) || !validChange(change)) throw new Refusal("invalid_request");
  const next = ++serial;
  const { promise: result, resolve } = Promise.withResolvers<AuthResult>();
  const unknown = () => ({ v: "1", method: "authResult", id, serial: next, status: "unknown" } as const);
  // The write may already have started when the lock-acquisition budget ends.
  // Allow the owner's terminal reply through its deadline or cancellation.
  const receiptBefore = Math.min(now + receiptLimit, operationBefore + deadlineGrace);
  let timer: ReturnType<typeof setTimeout>;
  const settle = (reply: AuthResult) => {
    pending.delete(next);
    clearTimeout(timer);
    signal?.removeEventListener("abort", cancel);
    resolve(reply);
  };
  let cancelling = false;
  const cancel = () => {
    if (cancelling || disconnected) return;
    cancelling = true;
    void send({ v: "1", type: "cancelAuth", id, serial: next });
    clearTimeout(timer);
    timer = setTimeout(() => settle(unknown()), Math.max(0, Math.min(receiptBefore - Date.now(), cancelGrace)));
  };
  timer = setTimeout(() => settle(unknown()), Math.max(0, receiptBefore - Date.now()));
  pending.set(next, { id, result, settle, ...(ticket === undefined ? { cancel } : {}) });
  try {
    void send({ v: "1", type: "saveAuth", id, serial: next, kind, change, before, binding, index, ticket });
  } catch {
    settle(unknown());
    throw new Refusal("invalid_request");
  }
  signal?.addEventListener("abort", cancel, { once: true });
  const reply = await result;
  if (reply.status !== "ok") throw new Refusal(errors[reply.status]);
  return { previous: version(reply.previous), version: version(reply.version) };
}
