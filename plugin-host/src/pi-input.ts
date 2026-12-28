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

const imageLimit = 20 << 20;
type Images = { remaining: number };

export class ImageInputError extends Error {}

function inlineImage(data: unknown, mimeType: string, images: Images, start = 0) {
  if (typeof data !== "string" || mimeType.length > 128) throw new ImageInputError("Invalid Pi inline image");
  const padding = data.endsWith("==") ? 2 : data.endsWith("=") ? 1 : 0;
  const bytes = Math.max(0, Math.floor((data.length - start) * 3 / 4) - padding);
  if (bytes > images.remaining) throw new ImageInputError("Pi inline images exceed 20 MiB");
  images.remaining -= bytes;
  return { type: "image", data: start ? data.slice(start) : data, mimeType };
}

function part(b: ObjectMap, images: Images) {
  const s = object(b.source);
  if (b.type === "text") return { type: "text", text: text(b.text) };
  if (b.type === "document") {
    if (s.type === "text") return { type: "text", text: text(s.data) };
    if (s.type === "content") return { type: "text", text: blocks(s.content).map(x => text(x.text)).join("\n") };
  }
  if (b.type !== "image") return;
  if (s.type === "base64") return inlineImage(s.data, text(s.media_type, "image/png"), images);
  if (s.type !== "url") return;
  const source = text(s.url);
  // The ordinary plugin transport is for configured upstreams. User images
  // need the gateway's separate URL policy, so Pi accepts inline data here.
  if (!source.startsWith("data:")) throw new ImageInputError("Pi requires inline image data");
  const comma = source.indexOf(",");
  const mime = comma > 0 && comma <= 140 ? /^data:([^;,]+);base64$/.exec(source.slice(0, comma)) : null;
  if (!mime) throw new ImageInputError("Invalid Pi inline image");
  return inlineImage(source, mime[1]!, images, comma + 1);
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
  const images = { remaining: imageLimit };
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
        const item = part(b, images);
        if (item) user.push(item);
        continue;
      }
      flush();
      const content = [];
      for (const x of blocks(b.content)) {
        const item = part(x, images);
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
