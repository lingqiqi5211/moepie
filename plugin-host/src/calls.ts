import { authCall, endAuthCall } from "./auth-commit.ts";
import type { Context } from "./context.ts";
import { Logins } from "./login.ts";
import { send } from "./pipes.ts";
import { legacyCheckin, providers, quota, Refusal, request } from "./provider.ts";
import { through } from "./route.ts";
import { reading, reward } from "./projection.ts";
import type { ErrorCode, LoginRequest, SignInProof, ToHost } from "./wire.ts";

type Open = Extract<ToHost, { method: "fetch" | "providers" | "usage" | "checkin" | "legacyCheckin" | LoginRequest["method"] }>;
const checkinErrors = new Set<ErrorCode>([
  "unsupported", "account_changed", "cancelled", "proxy", "refused", "invalid_request", "config_failed",
  "auth_busy", "auth_legacy", "auth_unsupported", "auth_unknown", "interrupted",
]);
type Control = Extract<ToHost, { method: "credit" | "upload" | "abort" }>;
const maximum = 65536;
const overhead = 2048;
const window = 524288;

function decode(data: string) {
  const bytes = Buffer.from(data, "base64");
  if (!bytes.length || bytes.toString("base64") !== data) throw new Refusal("invalid_request");
  return bytes;
}

type Reader = Pick<ReadableStreamDefaultReader<Uint8Array>, "read" | "cancel">;
class Call {
  readonly controller = new AbortController();
  reader?: Reader;
  private wake?: () => void;
  private remaining = window;
  private partial?: Uint8Array<ArrayBuffer>;
  private offset = 0;
  private ready = Promise.withResolvers<void>();

  constructor(readonly id: number) {}

  abort() {
    this.partial = undefined;
    this.ready.resolve();
    this.wake?.();
    this.controller.abort();
    void this.reader?.cancel().catch(() => {});
    this.reader = undefined;
  }

  async input(length: number) {
    if (length > 512 << 20) throw new Refusal("invalid_request");
    this.partial = new Uint8Array(length);
    await this.ready.promise;
    this.controller.signal.throwIfAborted();
    const bytes = this.partial;
    this.partial = undefined;
    return bytes;
  }

  accept(offset: number, data: string) {
    const bytes = decode(data);
    if (!this.partial || this.offset !== offset || bytes.length > maximum || offset + bytes.length > this.partial.length) {
      throw new Refusal("invalid_request");
    }
    this.partial.set(bytes, offset);
    this.offset += bytes.length;
    void send({ v: "1", type: "received", id: this.id, nextOffset: this.offset });
    if (this.offset === this.partial.length) this.ready.resolve();
  }

  credit(n: number) {
    if (n > window - this.remaining) throw new Refusal("invalid_request");
    this.remaining += n;
    this.wake?.();
  }

  private async room() {
    while (this.remaining <= overhead) {
      this.controller.signal.throwIfAborted();
      await new Promise<void>(resolve => { this.wake = resolve; });
      this.wake = undefined;
    }
    this.controller.signal.throwIfAborted();
  }

  private async chunks(reader: Reader) {
    for (;;) {
      await this.room();
      const { done, value } = await reader.read();
      if (done) return;
      const bytes = Buffer.from(value.buffer, value.byteOffset, value.byteLength);
      for (let offset = 0; offset < bytes.length;) {
        await this.room();
        const size = Math.min(maximum, this.remaining - overhead, bytes.length - offset);
        const data = bytes.subarray(offset, offset + size).toString("base64");
        this.remaining -= size + overhead;
        await send({ v: "1", id: this.id, type: "chunk", data });
        offset += size;
      }
    }
  }

  async reply(response: Response, proof?: SignInProof) {
    const { signal } = this.controller;
    const reader = this.reader = response.body?.getReader();
    try {
      signal.throwIfAborted();
      const headers: Record<string, string> = Object.create(null);
      let size = 0, count = 0;
      response.headers.forEach((value, key) => {
        size += Buffer.byteLength(key) + Buffer.byteLength(value) + 4;
        if (++count > 256 || size > maximum) throw new Refusal("interrupted");
        if (!key.startsWith("x-magpie-") && !/^(?:content-length|content-encoding|transfer-encoding|connection|set-cookie|cookie|authorization|proxy-authorization|x-api-key|x-goog-api-key)$/i.test(key)) headers[key] = value;
      });
      if (response.status < 200 || response.status > 599) throw new Refusal("interrupted");
      const said = response.headers.get("x-magpie-sign-in")?.trim().toLowerCase();
      const signIn = said === "expired" || said === "kept" || said === "renewed" ? said : undefined;
      const shape = response.status >= 400 && response.headers.get("x-magpie-shape-refused") === "1";
      const evidence = proof && (signIn ? signIn !== "kept" : response.ok || response.status === 401);
      await send({ v: "1", id: this.id, type: "head", status: response.status, headers,
        ...(signIn ? { signIn } : {}), ...(shape ? { shapeRefused: true } : {}), ...(evidence ? { proof } : {}) });
      if (reader) await this.chunks(reader);
      signal.throwIfAborted();
    } catch (error) {
      if (this.reader) void this.reader.cancel().catch(() => {});
      throw error;
    } finally { this.reader = undefined; }
  }
}

export class Calls {
  private readonly active = new Map<number, Call>();
  readonly logins: Logins;
  constructor(private readonly context: Context) { this.logins = new Logins(context); }

  close() {
    this.logins.close();
    for (const call of this.active.values()) call.abort();
    this.active.clear();
  }

  private fail(call: Call, code: ErrorCode) {
    if (!this.active.delete(call.id)) return;
    call.abort();
    void send({ v: "1", id: call.id, type: "error", code, reason: null });
  }

  control(frame: Control) {
    const call = this.active.get(frame.id);
    if (!call) return;
    try {
      switch (frame.method) {
        case "credit": return call.credit(frame.n);
        case "upload": return call.accept(frame.offset, frame.data);
        case "abort": this.active.delete(frame.id); call.abort();
      }
    } catch { this.fail(call, "invalid_request"); }
  }

  async start(frame: Open) {
    const { id } = frame;
    const call = new Call(id);
    this.active.set(id, call);
    return authCall({ id, signal: call.controller.signal }, () => this.run(frame, call));
  }

  private async run(frame: Open, call: Call) {
    const { v, id } = frame;
    try {
      if (frame.method === "providers") {
        const result = await providers(this.context, call.controller.signal, frame);
        if (this.active.delete(id)) await send({ v, id, type: "providers", providers: result });
        return;
      }
      if (frame.method === "legacyCheckin") {
        const { signal } = call.controller;
        const result = await through(frame.params.proxy,
          () => legacyCheckin(this.context, frame.params, frame.tag, signal), frame.params.global);
        signal.throwIfAborted();
        endAuthCall();
        if (this.active.delete(id)) await send({ v, id, type: "legacyCheckin", reward: result });
        return;
      }
      if (frame.method === "usage" || frame.method === "checkin") {
        const { value, rotation } = await through(frame.params.proxy,
          () => quota(this.context, frame.method, frame.params, call.controller.signal), frame.params.global);
        const result = frame.method === "usage" ? { v, id, type: "usage" as const, reading: reading(value) }
          : { v, id, type: "checkin" as const, reward: { ...reward(value), ...rotation } };
        endAuthCall();
        if (this.active.delete(id)) await send(result);
        return;
      }
      if (frame.method !== "fetch") {
        const reply = await this.logins.run(frame, call.controller.signal);
        if (this.active.delete(id)) await send({ v, id, ...reply });
        return;
      }
      const body = frame.bodyBytes ? await call.input(frame.bodyBytes) : frame.body ? decode(frame.body) : undefined;
      call.controller.signal.throwIfAborted();
      await through(frame.params.proxy, async () => {
        let proof: SignInProof | undefined;
        const response = await request(this.context, frame.params, body, call.controller.signal, found => { proof = found; });
        await call.reply(response, proof);
      }, frame.params.global);
      endAuthCall();
      if (this.active.delete(id)) await send({ v, id, type: "end" });
    } catch (error) {
      const code = error instanceof Refusal ? error.code : "interrupted";
      const checkin = frame.method === "checkin" || frame.method === "legacyCheckin";
      this.fail(call, checkin && !checkinErrors.has(code) ? "interrupted" : code);
    }
  }
}
