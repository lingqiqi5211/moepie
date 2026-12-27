import { object, text, type ObjectMap } from "./projection.ts";

export type Model = {
  id: string; api: string; provider: string; name?: string; type?: string; input?: string[];
  maxTokens?: number; contextWindow?: number; cost?: ObjectMap; reasoning?: boolean; thinkingLevelMap?: ObjectMap;
};
export type Thinking = {
  clampThinkingLevel?(model: Model, level: string): string;
  getSupportedThinkingLevels?(model: Model): string[];
};

// Messages has no field for a tool's thought signature. Don't replay signatures
// from a different provider, account revision or model, even with identical IDs.
const signatures = new Map<string, string>();
export function history(binding: string, model: Model) {
  const key = (id: unknown) => JSON.stringify([binding, model.provider, model.id, id]);
  return {
    remember(call: ObjectMap) {
      if (!text(call.id) || !text(call.thoughtSignature)) return;
      const k = key(call.id);
      signatures.delete(k);
      signatures.set(k, text(call.thoughtSignature));
      if (signatures.size > 4000) signatures.delete(signatures.keys().next().value!);
    },
    lookup: (id: unknown) => signatures.get(key(id)),
  };
}
export type History = ReturnType<typeof history>;

function blocks(value: unknown): ObjectMap[] {
  if (typeof value === "string") return [{ type: "text", text: value }];
  return Array.isArray(value) ? value.map(object) : [];
}

async function part(b: ObjectMap, signal: AbortSignal) {
  const s = object(b.source);
  if (b.type === "text") return { type: "text", text: text(b.text) };
  if (b.type === "document") {
    if (s.type === "text") return { type: "text", text: text(s.data) };
    if (s.type === "content") return { type: "text", text: blocks(s.content).map(x => text(x.text)).join("\n") };
  }
  if (b.type !== "image") return;
  if (s.type === "base64") return { type: "image", data: s.data, mimeType: text(s.media_type, "image/png") };
  if (s.type !== "url") return;
  const source = text(s.url), inline = /^data:([^;,]+);base64,(.*)$/s.exec(source);
  if (inline) return { type: "image", data: inline[2], mimeType: inline[1] };
  const url = new URL(source);
  if (!/^https?:$/.test(url.protocol) || url.username || url.password) throw new TypeError();
  const image = await fetch(url, { signal });
  if (!image.ok) { await image.body?.cancel(); throw new TypeError(); }
  return { type: "image", data: Buffer.from(await image.arrayBuffer()).toString("base64"),
    mimeType: image.headers.get("content-type")?.split(";")[0] || "image/png" };
}

function assistant(parts: ObjectMap[], model: Model, names: Map<string,string>, past: History) {
  const content: ObjectMap[] = [];
  for (const b of parts) {
    if (b.type === "text") content.push({ type: "text", text: text(b.text) });
    if (b.type === "thinking") content.push({ type: "thinking", thinking: text(b.thinking), thinkingSignature: b.signature });
    if (b.type === "redacted_thinking") content.push({ type: "thinking", thinking: "", thinkingSignature: b.data, redacted: true });
    if (b.type === "tool_use") {
      names.set(text(b.id), text(b.name));
      content.push({ type: "toolCall", id: b.id, name: b.name, arguments: b.input ?? {}, thoughtSignature: past.lookup(b.id) });
    }
  }
  if (!content.length) return;
  const zero = { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 };
  return { role: "assistant", content, api: model.api, provider: model.provider, model: model.id,
    usage: { ...zero, totalTokens: 0, cost: { ...zero, total: 0 } },
    stopReason: content.some(c => c.type === "toolCall") ? "toolUse" : "stop" };
}

export async function contextOf(body: ObjectMap, model: Model, past: History, signal: AbortSignal) {
  const timestamp = Date.now(), names = new Map<string,string>(), messages: ObjectMap[] = [];
  const systemPrompt = blocks(body.system).map(b => text(b.text)).filter(Boolean).join("\n\n");
  for (const m of blocks(body.messages)) {
    signal.throwIfAborted();
    const parts = blocks(m.content);
    if (m.role === "assistant") {
      const reply = assistant(parts, model, names, past);
      if (reply) messages.push({ ...reply, timestamp });
      continue;
    }
    let user: ObjectMap[] = [];
    const flush = () => {
      if (user.length) messages.push({ role: "user", content: user, timestamp });
      user = [];
    };
    for (const b of parts) {
      if (b.type !== "tool_result") {
        const item = await part(b, signal);
        if (item) user.push(item);
        continue;
      }
      flush();
      const content = [];
      for (const x of blocks(b.content)) {
        const item = await part(x, signal);
        if (item) content.push(item);
      }
      messages.push({ role: "toolResult", toolCallId: b.tool_use_id, toolName: names.get(text(b.tool_use_id)) || "tool",
        content, timestamp, isError: !!b.is_error });
    }
    flush();
  }
  const tools = blocks(body.tools).filter(t => t.name && (t.input_schema || !t.type || t.type === "custom"))
    .map(t => ({ name: t.name, description: text(t.description), parameters: t.input_schema ?? { type: "object", properties: {} } }));
  return { ...(systemPrompt && { systemPrompt }), messages, ...(tools.length && { tools }) };
}

function reasoning(body: ObjectMap, model: Model, ai: Thinking) {
  if (!model.reasoning) return;
  const thinking = object(body.thinking);
  let level = text(object(body.output_config).effort);
  if (!body.thinking || thinking.type === "disabled") {
    if (model.thinkingLevelMap?.off !== null || !ai.clampThinkingLevel) return;
    level = "minimal";
  } else if (!["minimal", "low", "medium", "high", "xhigh", "max"].includes(level)) {
    const n = Number(thinking.budget_tokens);
    level = thinking.type !== "enabled" || !(n > 0) ? "high" : n <= 4096 ? "low" : n <= 12000 ? "medium" : n <= 24000 ? "high" : "xhigh";
  }
  level = ai.clampThinkingLevel?.(model, level) ?? level;
  return level === "off" ? undefined : level;
}

export function optionsOf(body: ObjectMap, model: Model, ai: Thinking) {
  const max = Number(body.max_tokens), cap = model.maxTokens || undefined;
  return { maxTokens: max > 0 ? Math.min(max, cap ?? max) : cap, reasoning: reasoning(body, model, ai),
    ...(typeof body.temperature === "number" && { temperature: body.temperature }),
    toolChoice: object(body.tool_choice).type === "none" ? "none" : blocks(body.tools).length ? "auto" : undefined };
}
