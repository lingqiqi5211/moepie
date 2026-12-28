// Installed separately for each synthetic provider. No request leaves Bun.
type Input = { magpie: { load(id: string, values: Record<string, number>): void } };
type Auth = { key: string; accountId: string };

export default function fixture({ magpie }: Input, { id, version }: { id: string; version: number }) {
  const npm = id === "fixture" ? "@ai-sdk/openai-compatible" : "@ai-sdk/anthropic";
  const baseURL = "https://fixture.example/v1";
  let calls = 0;
  return {
    config(c: { provider: Record<string, unknown> }) { c.provider[id] = { api: baseURL, npm }; },
    provider: {
      id,
      models(_: unknown, { auth }: { auth: Auth }) {
        const name = auth.accountId;
        return { [name]: { name, api: { id: `native-${name}`, url: baseURL, npm } } };
      },
    },
    auth: {
      provider: id,
      methods: [{ type: "api", label: "Synthetic key" }],
      maxConcurrency: 2,
      async loader(get: () => Promise<Auth>) {
        return { baseURL, async fetch(url: string, request: RequestInit) {
          magpie.load(id, { calls: ++calls });
          const auth = await get();
          const label = auth.accountId;
          magpie.load(id, { [`calls-${label}`]: calls });
          const h = new Headers(request.headers);
          const key = id === "fixture" ? h.get("authorization")?.slice(7) : h.get("x-api-key");
          const body = JSON.parse(String(request.body));
          if (key !== `synthetic-${id}-${label}` || auth.key !== key || h.has("x-magpie-account") ||
              h.has("x-moepie-trail") || h.has("proxy-authorization") || body.model !== `native-${label}`) {
            throw new Error("incorrect route");
          }
          if (id !== "fixture") {
            if (url !== `${baseURL}/messages/count_tokens` || !h.get("anthropic-version")) throw new Error("incorrect count");
            return Response.json({ input_tokens: 85231 });
          }
          if (url !== `${baseURL}/chat/completions`) throw new Error("incorrect endpoint");
          const messages = JSON.stringify(body.messages);
          if (label === "left" && messages.includes("fixture-declined-unmarked")) {
            return Response.json({error:{message:"fixture declined"}}, {status:400});
          }
          if (label === "left" && messages.includes("fixture-shape-")) {
            const status = messages.includes("fixture-shape-422") ? 422 : 400;
            return Response.json({error:{message:"fixture declined"}}, {status, headers:{"x-magpie-shape-refused":"1"}});
          }
          if (label === "left" && messages.includes("fixture-sign-in-kept")) {
            return Response.json({error:{code:"invalid_api_key",message:"fixture declined"}}, {status:401, headers:{"x-magpie-sign-in":"kept"}});
          }
          if (label === "left" && messages.includes("fixture-sign-in-verify")) {
            return Response.json({error:{message:"Verify your account"}}, {status:401, headers:{"x-magpie-sign-in":"kept"}});
          }
          if (label === "left" && messages.includes("fixture-sign-in-expired")) {
            return Response.json({error:{message:"fixture declined"}}, {status:502, headers:{"x-magpie-sign-in":"expired"}});
          }
          if (label === "left" && messages.includes("fixture-model-only")) {
            return Response.json({error:{message:"The model does not exist or you do not have access to it."}}, {status:401});
          }
          const content = `${id}-${label}-${version}`;
          const usage = { prompt_tokens: 7, completion_tokens: 2, magpie_deferred: { prompt_tokens: 3, completion_tokens: 1 } };
          if (!body.stream) return Response.json({ model: body.model, usage,
            choices: [{ index: 0, message: { role: "assistant", content }, finish_reason: "stop" }] });
          const chunk = { choices: [{ index: 0, delta: { content }, finish_reason: null }] };
          return new Response(new ReadableStream({
            start(c) { c.enqueue(new TextEncoder().encode(`data: ${JSON.stringify(chunk)}\n\n`)); },
            cancel() { magpie.load(id, { cancelled: 1 }); },
          }), { headers: { "content-type": "text/event-stream" } });
        } };
      },
    },
  };
}
