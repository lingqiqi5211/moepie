// No network. Replies name the serving generation and account class.
// Test markers record stream cancellation and the single OAuth renewal.
import { writeFileSync } from "node:fs";
import { join } from "node:path";

type Credential = { key?: string; access?: string; refresh?: string; accountId?: string; expires?: number };
export default function sample({ directory }: { directory: string },
  { version, id = "example-local", interactive = false }: { version: number; id?: string; interactive?: boolean }) {
  const baseURL = "https://example.invalid/v1";
  const names = new Map([["synthetic-free", "free"], ["synthetic-saved", "saved"], ["synthetic-fresh", "saved"], ["synthetic-other", "other"]]);
  const keyFor = (row: Credential) => names.get(row.key ?? row.access ?? "") ?? "invalid";
  const keyless = { type: "api", keyless: true, authorize: async () => ({ type: "success", key: "synthetic-free" }) };
  const oauth = { type: "oauth", prompts: [{ type: "text", key: "name", message: "Name" }],
    authorize(inputs: Record<string, string>) {
      return { method: "code", url: "https://login.invalid/?state=valid&redirect_uri=https%3A%2F%2Fapp.invalid%2Fdone",
        instructions: "Use this test page", callback: (code: string) => {
          if (code !== "accepted" && code !== "reconnected") return { type: "failed" };
          const reconnect = code === "reconnected";
          return { type: "success", accountId: inputs.name, refresh: "synthetic-refresh", custom: "retained",
            access: reconnect ? "synthetic-saved" : "synthetic-expired", expires: reconnect ? 4102444800000 : 1 };
        } };
    } };
  return {
    config(config: { provider: Record<string, unknown> }) {
      config.provider[id] = { npm: "@ai-sdk/openai-compatible", api: baseURL };
    },
    provider: {
      id,
      models(_: unknown, { auth }: { auth: Credential }) {
        if (!auth) return {};
        const model = `${keyFor(auth)}-${version}`;
        const listed = { [model]: { name: model } };
        return interactive ? listed : { ...listed, forbidden: { name: "forbidden" } };
      },
    },
    auth: {
      provider: id,
      methods: interactive ? [keyless, oauth, { type: "api" }] : [keyless],
      refresh(auth: Credential, provider: string) {
        if (auth.refresh !== "synthetic-refresh" || auth.accountId !== "person" || provider !== "example-local") {
          throw new Error("unexpected renewal seat");
        }
        writeFileSync(join(directory, "refreshed.txt"), provider + "\n", { flag: "ax" });
        return { access: "synthetic-fresh", expires: 4102444800000 };
      },
      async loader(get: () => Promise<Credential>) {
        const credential = await get();
        return { baseURL, apiKey: credential.key ?? credential.access, async fetch(_: string, request: RequestInit) {
          const current = await get();
          const key = current.key ?? current.access;
          const model = `${keyFor(current)}-${version}`;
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
