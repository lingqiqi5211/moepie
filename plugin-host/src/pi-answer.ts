import type { History } from "./pi-input.ts";
import { object, text, type ObjectMap } from "./projection.ts";

type Message = { usage?: ObjectMap; content?: ObjectMap[]; errorMessage?: string };
export type Event = { type: string; partial?: Message; message?: Message; error?: Message; reason?: string;
  contentIndex?: number; delta?: string; toolCall?: ObjectMap };
export type Vendor = { status?: number; headers?: RequestInit["headers"] };
type Output = { model: string; stream: boolean; past: History; vendor?: Vendor; signal: AbortSignal; release?: () => void };
const errors = new Map([[400, "invalid_request_error"], [401, "authentication_error"], [403, "permission_error"],
  [404, "not_found_error"], [413, "request_too_large"], [429, "rate_limit_error"], [529, "overloaded_error"]]);
const tooLong = /prompt is too long|context (length|window)|too many tokens|maximum context/i;

function status(out: Output, e: Event) {
  if (e.reason === "aborted" || out.signal.aborted) return 499;
  const code = out.vendor?.status, msg = e.error?.errorMessage ?? "";
  if (code && code >= 400 && code < 600) return code;
  if (tooLong.test(msg)) return 400;
  const digits = /\b[45]\d\d\b/.exec(msg);
  if (digits) return Number(digits[0]);
  if (/not configured|no api key|unauthori[sz]ed|sign in|log ?in again|invalid_grant/i.test(msg)) return 401;
  return /quota|rate.?limit|too many requests|usage limit/i.test(msg) ? 429 : 502;
}

// Never serialize an extension's exception, stack or unfiltered response headers.
function problem(code: number, msg = "") {
  return { type: errors.get(code) ?? "api_error", message: code === 400 && tooLong.test(msg) ? "prompt is too long" : "Pi request failed" };
}
export function failure(code: number, vendor?: Vendor, msg?: string) {
  const headers = new Headers();
  for (const [k,v] of new Headers(vendor?.headers)) if (/^(retry-after$|x-ratelimit-|anthropic-ratelimit-)/i.test(k)) headers.set(k, v);
  return Response.json({ type: "error", error: problem(code, msg) }, { status: code, headers });
}
const stop = (e: Event) => e.reason === "length" ? "max_tokens" : e.reason === "toolUse" ? "tool_use" : "end_turn";
function usage(u?: ObjectMap) {
  return { input_tokens: u?.input ?? 0, output_tokens: u?.output ?? 0,
    cache_read_input_tokens: u?.cacheRead ?? 0, cache_creation_input_tokens: u?.cacheWrite ?? 0 };
}
function complete(e: Event, past: History) {
  const content: ObjectMap[] = [];
  for (const c of e.message?.content ?? []) {
    if (c.type === "text" && c.text) content.push({ type: "text", text: c.text });
    if (c.type === "thinking") {
      if (c.redacted) content.push({ type: "redacted_thinking", data: c.thinkingSignature ?? "" });
      else if (c.thinking || c.thinkingSignature) content.push({ type: "thinking", thinking: c.thinking ?? "", signature: c.thinkingSignature ?? "" });
    }
    if (c.type === "toolCall") {
      past.remember(c);
      content.push({ type: "tool_use", id: c.id, name: c.name, input: c.arguments ?? {} });
    }
  }
  return { content, stop_reason: stop(e), usage: usage(e.message?.usage) };
}

const encoder = new TextEncoder();
const frame = (type: string, data = {}) => encoder.encode(`event: ${type}\ndata: ${JSON.stringify({ type, ...data })}\n\n`);

class Blocks {
  private index = 0;
  private readonly open = new Map<number,number>();
  private *begin(key: number, block: ObjectMap) {
    if (this.open.has(key)) return;
    const index = this.index++;
    this.open.set(key, index);
    yield frame("content_block_start", { index, content_block: block });
  }
  private *end(key: number) {
    const index = this.open.get(key);
    if (this.open.delete(key)) yield frame("content_block_stop", { index });
  }
  *write(e: Event, out: Output) {
    const key = e.contentIndex ?? 0;
    const delta = (value: ObjectMap) => frame("content_block_delta", { index: this.open.get(key), delta: value });
    if (e.type === "text_delta" || e.type === "thinking_delta") {
      if (!e.delta) return;
      const type = e.type === "text_delta" ? "text" : "thinking";
      yield* this.begin(key, { type, [type]: "" });
      yield delta({ type: e.type, [type]: e.delta });
    } else if (e.type === "text_end") yield* this.end(key);
    else if (e.type === "thinking_end") {
      const c = e.partial?.content?.[key], signature = text(c?.thinkingSignature);
      if (c?.redacted) {
        yield* this.end(key);
        if (signature) yield* this.begin(key, { type: "redacted_thinking", data: signature });
      } else if (signature) {
        yield* this.begin(key, { type: "thinking", thinking: "" });
        yield delta({ type: "signature_delta", signature });
      }
      yield* this.end(key);
    } else if (e.type === "toolcall_end") {
      const call = object(e.toolCall);
      out.past.remember(call);
      yield* this.begin(key, { type: "tool_use", id: call.id, name: call.name, input: {} });
      yield delta({ type: "input_json_delta", partial_json: JSON.stringify(call.arguments ?? {}) });
      yield* this.end(key);
    } else if (e.type === "done" || e.type === "error") {
      for (const id of this.open.keys()) yield* this.end(id);
      if (e.type === "error") yield frame("error", { error: problem(status(out, e), e.error?.errorMessage) });
      else {
        yield frame("message_delta", { delta: { stop_reason: stop(e), stop_sequence: null }, usage: usage(e.message?.usage) });
        yield frame("message_stop");
      }
    }
  }
}

async function* encode(events: AsyncIterator<Event>, first: Event, start: ObjectMap, out: Output) {
  yield frame("message_start", { message: start });
  const blocks = new Blocks();
  try {
    let event = first;
    while (!out.signal.aborted) {
      yield* blocks.write(event, out);
      if (event.type === "done" || event.type === "error") return;
      const next = await events.next();
      event = next.done ? { type: "error" } : next.value;
    }
  } catch { yield* blocks.write({ type: "error" }, out); }
}

export async function answer(source: AsyncIterable<Event>, out: Output) {
  const events = source[Symbol.asyncIterator]();
  let streaming = false, closed = false;
  const close = () => {
    if (closed) return;
    closed = true;
    out.release?.();
    out.signal.removeEventListener("abort", close);
    try { void events.return?.().catch(() => {}); } catch { /* extension cleanup */ }
  };
  out.signal.addEventListener("abort", close, { once: true });
  try {
    let initial: ObjectMap | undefined, prompt: ObjectMap | undefined;
    const message = { id: "msg_pi_" + crypto.randomUUID(), type: "message", role: "assistant", model: out.model, stop_sequence: null };
    for (;;) {
      out.signal.throwIfAborted();
      const next = await events.next();
      if (next.done) return failure(502);
      const e = next.value;
      if (e.type === "error") return failure(status(out, e), out.vendor, e.error?.errorMessage);
      const u = e.partial?.usage ?? e.message?.usage;
      if (u && (u.input || u.cacheRead || u.cacheWrite)) prompt ??= u;
      if (e.type === "start") { if (!initial) initial = { output: u?.output }; continue; }
      if (!out.stream) {
        if (e.type === "done") return Response.json({ ...message, ...complete(e, out.past) });
        continue;
      }
      // Pi mutates later partials through the turn. Only the start event
      // owns the initial output count, even when input arrives later.
      const start = { ...message, content: [], stop_reason: null, usage: usage({ ...prompt, output: initial?.output }) };
      const chunks = encode(events, e, start, out);
      const body = new ReadableStream<Uint8Array>({
        async pull(controller) {
          const frame = await chunks.next();
          if (frame.done) { close(); controller.close(); }
          else controller.enqueue(frame.value);
        },
        cancel() { close(); void chunks.return(undefined).catch(() => {}); },
      }, { highWaterMark: 0 });
      streaming = true;
      return new Response(body, { headers: { "content-type": "text/event-stream", "cache-control": "no-cache" } });
    }
  } catch (error) {
    return failure(status(out, { type: "error", error: { errorMessage: text(object(error).message) } }), out.vendor);
  } finally { if (!streaming) close(); }
}
