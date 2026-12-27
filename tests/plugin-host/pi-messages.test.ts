import { expect, test } from "bun:test";
import { answer, type Event } from "../../plugin-host/src/pi-answer.ts";
import { contextOf, history, optionsOf } from "../../plugin-host/src/pi-input.ts";

const model = { id: "demo", api: "local", provider: "fake", reasoning: true, maxTokens: 8000, thinkingLevelMap: { off: null } };
const signal = new AbortController().signal;
const past = history("one", model);
const target = { model: model.id, stream: true, signal, past };
const call = { type: "toolCall", id: "c", name: "read", arguments: { file: "a" }, thoughtSignature: "opaque" };
const thought = { type: "thinking", thinking: "why", thinkingSignature: "sig" };
const usage = { input: 11, output: 7, cacheRead: 3, cacheWrite: 2 };
const message = { content: [thought, call], usage };
async function* events(): AsyncGenerator<Event> {
  const initial = { usage: { input: 0, output: 0 } };
  yield { type: "start", partial: initial };
  initial.usage.output = 7;
  yield { type: "thinking_delta", delta: "why", partial: message };
  yield { type: "thinking_end", partial: message };
  yield { type: "toolcall_end", toolCall: call, contentIndex: 1 };
  yield { type: "done", message, reason: "toolUse" };
}

test("Pi snapshots prompt and output separately, replays thought signatures only to the selected account and model", async () => {
  const stream = await answer(events(), target);
  const body = await stream.text();
  expect(body).not.toContain("opaque");
  const data = body.split("\n").filter(line => line.startsWith("data: ")).map(line => JSON.parse(line.slice(6)));
  expect(data[0].message.usage).toEqual({ input_tokens: 11, output_tokens: 0, cache_read_input_tokens: 3, cache_creation_input_tokens: 2 });
  expect(data[3].delta).toEqual({ type: "signature_delta", signature: "sig" });
  expect(data[6].delta.partial_json).toBe('{"file":"a"}');
  expect(data.at(-2).usage.output_tokens).toBe(7);
  expect(data.at(-2).delta.stop_reason).toBe("tool_use");
  expect(data.at(-1).type).toBe("message_stop");
  expect(past.lookup("c")).toBe("opaque");
  expect(history("two", model).lookup("c")).toBeUndefined();
  expect(history("one", { ...model, id: "other" }).lookup("c")).toBeUndefined();
  const json = await (await answer(events(), { ...target, stream: false })).json() as { content: unknown[] };
  expect(json.content).toEqual([{ type: "thinking", thinking: "why", signature: "sig" },
    { type: "tool_use", id: "c", name: "read", input: { file: "a" } }]);
  const ctx = await contextOf({ system: [{ text: "one" }, { text: "two" }], tools: [{ name: "read" }],
    messages: [{ role: "assistant", content: json.content }, { role: "user", content: [
      { type: "text", text: "before" }, { type: "tool_result", tool_use_id: "c", content: "ok" },
      { type: "image", source: { type: "url", url: "data:image/png;base64,AA==" } },
      { type: "document", source: { type: "content", content: [{ text: "a" }, { text: "b" }] } },
    ] }] }, model, past, signal);
  expect(ctx.systemPrompt).toBe("one\n\ntwo");
  expect(ctx.messages.map(m => m.role)).toEqual(["assistant", "user", "toolResult", "user"]);
  expect(ctx.messages[0]?.content).toEqual([thought, call]);
  expect(ctx.messages[2]?.toolName).toBe("read");
  expect(ctx.messages[3]?.content).toEqual([{ type: "image", data: "AA==", mimeType: "image/png" }, { type: "text", text: "a\nb" }]);
});

test("Pi clamps reasoning, stops reading on cancel and sanitizes pre-head and late failures", async () => {
  const ai = { clampThinkingLevel: () => "low" };
  expect(optionsOf({}, model, ai).reasoning).toBe("low");
  expect(optionsOf({ max_tokens: 9000, thinking: { type: "enabled", budget_tokens: 12000 } }, model, {})).toMatchObject({ maxTokens: 8000, reasoning: "medium" });
  let read = 0, closed = 0;
  async function* slow(): AsyncGenerator<Event> {
    try {
      read++;
      yield { type: "text_delta", delta: "a" };
      read++;
      throw new Error("fixture-private");
    } finally { closed++; }
  }
  const result = await answer(slow(), target);
  await Bun.sleep(10);
  expect(read).toBe(1);
  await result.body!.cancel();
  expect(read).toBe(1);
  expect(closed).toBe(1);
  const late = await (await answer(slow(), target)).text();
  expect(late).toContain("event: error");
  expect(late).not.toContain("fixture-private");
  expect(late).not.toContain("message_stop");
  async function* denied(): AsyncGenerator<Event> {
    yield { type: "error", error: { errorMessage: "fixture-private 401" } };
  }
  const refusal = await answer(denied(), { ...target, vendor: { status: 429, headers: { "retry-after": "5", "set-cookie": "fixture-private" } } });
  expect(refusal.status).toBe(429);
  expect(refusal.headers.get("retry-after")).toBe("5");
  expect(refusal.headers.has("set-cookie")).toBe(false);
  expect(await refusal.text()).not.toContain("fixture-private");
});
