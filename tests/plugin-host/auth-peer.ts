import { strict as assert } from "node:assert";
import { isUtf8 } from "node:buffer";
import { createHash } from "node:crypto";
import { readFileSync, renameSync, statSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import type { AuthReserved, AuthVersion, FromHost, ToHost, WriteGuard } from "../../plugin-host/src/wire.ts";

type Envelope = { v: "1"; id: number };
export type SaveAuth = Envelope & {
  type: "saveAuth"; serial: number; kind: "login" | "logout" | "set" | "late" | "renew" | "check";
  change: { key: string; body?: string; expected: Record<string, string | null>; markers: Record<string, string>; reconnect: boolean; observed?: AuthVersion };
  before: number; binding?: string; index?: number; ticket?: number;
};
type Reserve = Envelope & { type: "reserveAuth"; ticket: number; key: string; binding?: string };
type Release = Envelope & { type: "releaseAuth"; ticket: number };
type Cancel = Envelope & { type: "cancelAuth"; serial: number };
export type AuthFrame = SaveAuth | Reserve | Release | Cancel;
export type AuthResult = Envelope & {
  method: "authResult"; serial: number;
  status: "ok" | "busy" | "changed" | "cancelled" | "legacy" | "unsupported" | "failed" | "unknown";
  previous?: AuthVersion; version?: AuthVersion;
};

function shape(value: unknown, allowed: string, required: string) {
  assert(value && typeof value === "object" && !Array.isArray(value), "Invalid private object");
  assert(Object.keys(value).every(key => allowed.split(" ").includes(key)), "Unexpected private field");
  assert(required.split(" ").every(key => Object.hasOwn(value, key)), "Missing private field");
}

function uint(value: number) { return Number.isInteger(value) && value > 0 && value <= 0xffffffff; }

function privateFrame(frame: { type: string }): AuthFrame | undefined {
  if (!["saveAuth", "cancelAuth", "reserveAuth", "releaseAuth"].includes(frame.type)) return;
  const message = frame as AuthFrame;
  assert(message.v === "1" && uint(message.id), "Invalid private envelope");
  if ("binding" in message) assert(typeof message.binding === "string" && message.binding.length > 0, "Invalid binding");
  const common = "v type id";
  switch (message.type) {
    case "reserveAuth":
      shape(message, `${common} ticket key binding`, `${common} ticket key`);
      assert(uint(message.ticket) && typeof message.key === "string" && message.key.length > 0, "Invalid reservation");
      break;
    case "releaseAuth":
      shape(message, `${common} ticket`, `${common} ticket`);
      assert(uint(message.ticket), "Invalid release");
      break;
    case "cancelAuth":
      shape(message, `${common} serial`, `${common} serial`);
      assert(uint(message.serial), "Invalid cancellation");
      break;
    case "saveAuth": {
      const required = `${common} serial kind change before`;
      shape(message, `${required} binding index ticket`, required);
      assert(uint(message.serial) && Number.isSafeInteger(message.before) && message.before > 0, "Invalid save envelope");
      if (message.index !== undefined) assert(Number.isInteger(message.index) && message.index >= 0, "Invalid plugin index");
      if (message.ticket !== undefined) assert(uint(message.ticket), "Invalid save ticket");
      assert(["login", "logout", "set", "late", "renew", "check"].includes(message.kind), "Invalid save kind");
      const change = message.change;
      shape(change, "key body expected markers reconnect observed", "key expected markers reconnect");
      assert((message.kind === "late") === !!change.observed, "Invalid comparison version");
      assert(typeof change.key === "string" && change.key.length > 0 && typeof change.reconnect === "boolean", "Invalid save change");
      assert(Object.hasOwn(change.expected, change.key), "Missing target precondition");
      assert(Object.values(change.expected).every(before => before === null || typeof before === "string"), "Invalid preconditions");
      assert(Object.values(change.markers).every(marker => typeof marker === "string" && marker.length > 0), "Invalid refresh markers");
      if (message.kind === "check") assert(change.body === undefined && !change.reconnect, "Invalid check change");
      if (change.body !== undefined) {
        assert(typeof change.body === "string", "Expected serialized body");
        assert(parseObject(Buffer.from(change.body)), "Invalid serialized body");
      }
      break;
    }
  }
  return message;
}

function bytes(path: string) {
  try { return readFileSync(path); }
  catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
  }
}

function parseObject(data: Buffer): Record<string, unknown> | undefined {
  if (!isUtf8(data)) return;
  try {
    const parsed = JSON.parse(data.toString());
    if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) return parsed;
  } catch { /* a test may provide damaged bytes */ }
}

function version(path: string): AuthVersion {
  const stat = statSync(path, { bigint: true });
  return {
    modified: String(stat.mtimeNs), size: Number(stat.size),
    ...(process.platform === "win32" ? { created: String(stat.birthtimeNs) } : { inode: String(stat.ino) }),
  };
}

function replace(path: string, data: Buffer | string) {
  const temp = `${path}.peer-${crypto.randomUUID()}.tmp`;
  writeFileSync(temp, data, { flag: "wx", mode: 0o600 });
  // Bun children can briefly hold a Win32 read handle that denies rename.
  // Keep this fixture atomic and surface persistent failures to the test.
  for (let attempt = 0; ; attempt++) {
    try { renameSync(temp, path); return; }
    catch (error) {
      const code = (error as NodeJS.ErrnoException).code;
      if (process.platform !== "win32" || attempt === 20 || !["EPERM", "EACCES", "EBUSY"].includes(code ?? "")) throw error;
      Bun.sleepSync(5);
    }
  }
}

const guardPaths = ["plugins.json", "plugins.json.bak", "settings.json", "v2/providers.json", "v2/gateway.json"];
function markersMatch(path: string, markers: SaveAuth["change"]["markers"]) {
  return Object.entries(markers).every(([key, marker]) => {
    const hash = createHash("sha256").update(key).digest("hex").slice(0, 16);
    return bytes(`${path}.renew-${hash}.lock`)?.toString() === marker;
  });
}

// Only the test runner owns this peer. File locking, durability and recovery
// under contention are exercised against the Rust store in the Rust tests.
export class AuthPeer {
  readonly seen: AuthFrame[] = [];
  paused = false;
  pauseReservations = false;
  dropCancellationReply = false;
  private readonly pending = new Map<number, SaveAuth>();
  private readonly reservations = new Map<number, Reserve>();
  private readonly writes = new Map<number, { kind: "login" | "logout"; guard?: WriteGuard }>();
  private readonly starting = new Map<number, number>();
  private readonly path: string;
  private serial = 0;
  private ticket = 0;
  private change = Promise.withResolvers<void>();
  private closed = false;

  constructor(private readonly cwd: string, private readonly send: (reply: AuthReserved | AuthResult) => void, private readonly publicOnly: boolean) {
    this.path = resolve(cwd, "plugin-auth.json");
  }

  request(frame: ToHost) {
    if (frame.method === "commitLogin" || frame.method === "signOut") {
      this.writes.set(frame.id, { kind: frame.method === "commitLogin" ? "login" : "logout", guard: frame.guard });
    }
  }

  incoming(frame: FromHost) {
    const message = privateFrame(frame);
    if (!message) {
      if (frame.type === "progress") {
        const { id, index, done } = frame;
        if (done) this.starting.delete(index);
        else this.starting.set(index, id);
      }
      if (frame.type === "error" || frame.type === "saved" || frame.type === "ack") this.writes.delete(frame.id);
      return false;
    }
    assert(!this.publicOnly, "Public host emitted a private storage message");
    switch (message.type) {
      case "reserveAuth":
        assert(message.ticket > this.ticket, "Nonmonotonic auth ticket");
        this.ticket = message.ticket;
        this.reservations.set(message.ticket, message);
        if (!this.pauseReservations) this.grant(message, true);
        break;
      case "releaseAuth":
        assert(this.reservations.get(message.ticket)?.id === message.id, "Unmatched auth release");
        this.reservations.delete(message.ticket);
        break;
      case "saveAuth":
        assert(message.serial > this.serial, "Nonmonotonic save serial");
        this.serial = message.serial;
        this.admission(message);
        this.pending.set(message.serial, message);
        if (!this.paused) this.finish(message);
        break;
      case "cancelAuth": {
        // A completed save already has a terminal reply in the pipe.
        const save = this.pending.get(message.serial);
        if (save) {
          assert(save.id === message.id, "Unmatched auth cancellation");
          const reply = this.settle(save, "cancelled");
          if (!this.dropCancellationReply) this.send(reply);
        }
        break;
      }
    }
    this.seen.push(message);
    this.change.resolve();
    this.change = Promise.withResolvers<void>();
    return true;
  }

  private admission(save: SaveAuth) {
    if (save.kind === "late") {
      assert(save.index !== undefined && save.binding && save.ticket === undefined && save.change.body &&
        Object.keys(save.change.expected).length === 1, "Invalid late save");
    } else if (save.index !== undefined) {
      assert(this.starting.get(save.index) === save.id && save.kind === "set" && save.ticket === undefined &&
        save.binding === undefined, "Invalid init save");
    } else if (save.kind === "login" || save.kind === "logout") {
      const write = this.writes.get(save.id);
      assert(write?.kind === save.kind && save.ticket === undefined, "Save did not match a login or logout request");
      if (write.guard) assert(save.before <= write.guard.before, "Save exceeded its guard deadline");
    } else {
      const reserve = this.reservations.get(save.ticket ?? 0);
      assert(reserve && reserve.id === save.id && reserve.key === save.change.key && reserve.binding === save.binding,
        "Save did not match its reservation");
    }
  }

  async until<T extends AuthFrame["type"]>(type: T, after = 0) {
    for (;;) {
      const event = this.seen.slice(after).find(m => m.type === type);
      if (event) return event as Extract<AuthFrame, { type: T }>;
      if (this.closed) throw new Error(`Missing private frame: ${type}`);
      await this.change.promise;
    }
  }

  close() {
    this.closed = true;
    this.change.resolve();
  }

  grant(reserve: Reserve, granted: boolean) {
    this.send({ v: "1", method: "authReserved", id: reserve.id, ticket: reserve.ticket, granted });
  }

  finish(save: SaveAuth, status?: AuthResult["status"]) {
    this.send(this.settle(save, status));
  }

  deferReply(save: SaveAuth) {
    const reply = this.settle(save);
    return () => this.send(reply);
  }

  private settle(save: SaveAuth, status?: AuthResult["status"]): AuthResult {
    assert(this.pending.get(save.serial) === save, "Save is no longer pending");
    this.pending.delete(save.serial);
    let reply: Pick<AuthResult, "status" | "previous" | "version">;
    try { reply = status ? { status } : this.apply(save); }
    catch (error) {
      const { code, syscall } = (error ?? {}) as NodeJS.ErrnoException;
      if (code && syscall && /^[A-Z]+$/.test(code) && /^[a-z]+$/.test(syscall)) {
        throw new Error(`Private storage fixture failed: ${syscall} ${code}`);
      }
      throw new Error("Private storage fixture failed");
    }
    return { v: "1", method: "authResult", id: save.id, serial: save.serial, ...reply };
  }

  private apply(save: SaveAuth): Pick<AuthResult, "status" | "previous" | "version"> {
    if (Date.now() >= save.before) return { status: "busy" };
    const guard = this.writes.get(save.id)?.guard;
    if (guard && !guard.config.every((expected, index) => {
      const observed = bytes(resolve(this.cwd, guardPaths[index]!));
      return expected === (observed === undefined ? null : createHash("sha256").update(observed).digest("hex"));
    })) return { status: "changed" };
    const { key, body, expected, markers, reconnect } = save.change;
    const current = bytes(this.path);
    const healthy = current === undefined ? {} : parseObject(current);
    const backup = healthy ? undefined : bytes(`${this.path}.bak`);
    const all = healthy ?? (backup && parseObject(backup));
    if (!all) return { status: "failed" };
    const matches = Object.entries(expected).every(([slot, before]) =>
      (Object.hasOwn(all, slot) ? JSON.stringify(all[slot]) : null) === before);
    if (!matches || !markersMatch(this.path, markers)) return { status: "changed" };
    const previous = current && healthy ? version(this.path) : undefined;
    const observed = save.change.observed;
    if (observed && (!previous || previous.modified !== observed.modified || previous.size !== observed.size ||
        previous.inode !== observed.inode || previous.created !== observed.created)) return { status: "changed" };
    const unchanged = Object.keys(expected).length === 1 && (body ?? null) === expected[key];
    if (save.kind === "check" || (healthy && unchanged && !reconnect)) return { status: "ok", previous, version: previous };
    for (const slot of Object.keys(expected)) delete all[slot];
    if (body !== undefined) Object.defineProperty(all, key, { value: JSON.parse(body), enumerable: true });
    if (current && !(healthy && unchanged)) {
      replace(healthy ? `${this.path}.bak` : `${this.path}.bad-peer`, current);
    }
    replace(this.path, current && healthy && unchanged ? current : JSON.stringify(all, null, 2) + "\n");
    return { status: "ok", previous, version: version(this.path) };
  }
}
