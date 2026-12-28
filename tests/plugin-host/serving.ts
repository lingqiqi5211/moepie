// No network or persistent writes. The response identifies which generation and
// which of the two kinds of credential actually served the request.
import { writeFileSync } from "node:fs";
import { join } from "node:path";

type Credential = { key: string };
export default function sample({ directory }: { directory: string }, { version }: { version: number }) {
  const id = "example-local";
  const baseURL = "https://example.invalid/v1";
  const names = new Map([["synthetic-free", "free"], ["synthetic-saved", "saved"], ["synthetic-other", "other"]]);
  const keyFor = (key: string) => names.get(key) ?? "invalid";
  return {
    config(config: { provider: Record<string, unknown> }) {
      config.provider[id] = { npm: "@ai-sdk/openai-compatible", api: baseURL };
    },
    provider: {
      id,
      models(_: unknown, { auth }: { auth: Credential }) {
        const model = `${keyFor(auth.key)}-${version}`;
        return { [model]: { name: model }, forbidden: { name: "forbidden" } };
      },
    },
    auth: {
      provider: id,
      methods: [{ type: "api", keyless: true, authorize: async () => ({ type: "success", key: "synthetic-free" }) }],
      async loader(get: () => Promise<Credential>) {
        return { baseURL, async fetch(_: string, request: RequestInit) {
          const { key } = await get();
          const model = `${keyFor(key)}-${version}`;
          const headers = new Headers(request.headers);
          const payload = JSON.parse(String(request.body));
          if (headers.get("authorization") !== `Bearer ${key}` || headers.has("x-magpie-account") ||
              payload.model !== model) throw new Error("unexpected seat");
          if (payload.stream) {
            const chunk = { choices: [{ index: 0, delta: { content: model }, finish_reason: null }] };
            return new Response(new ReadableStream({
              start(c) { c.enqueue(new TextEncoder().encode(`data: ${JSON.stringify(chunk)}\n\n`)); },
              cancel() { writeFileSync(join(directory, "cancelled.txt"), model); },
            }), { headers: { "content-type": "text/event-stream" } });
          }
          return Response.json({ model, choices: [{ index: 0, message: { role: "assistant", content: model }, finish_reason: "stop" }],
            usage: { prompt_tokens: 2, completion_tokens: 1, magpie_deferred: { prompt_tokens: 4, completion_tokens: 3 } } });
        } };
      },
    },
  };
}
