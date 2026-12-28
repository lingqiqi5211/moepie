// Local OpenCode fixture. No network, filesystem, SDK or real credentials.
type Input = { magpie: { option(provider: string, key: string): boolean } };
type Auth = { type: "api"; key: string };
type GetAuth = () => Promise<Auth>;
const id = "local-demo";
const npm = "@ai-sdk/openai-compatible";
const baseURL = "https://local-demo.invalid/v1";

function seat(auth?: Auth) {
  if (auth?.type === "api" && auth.key === "fixture-a") return "a";
  if (auth?.type === "api" && auth.key === "fixture-b") return "b";
  throw new Error("Unknown fixture account");
}

function reply(name: string) {
  const usage = { prompt_tokens: 7, completion_tokens: 2, magpie_deferred: { prompt_tokens: 3, completion_tokens: 1 } };
  const body = new ReadableStream<Uint8Array>({
    start(controller) {
      const encoder = new TextEncoder();
      const choices = [{ index: 0, delta: { content: name }, finish_reason: "stop" }];
      controller.enqueue(encoder.encode(`data: ${JSON.stringify({ choices, usage })}\n\n`));
      controller.enqueue(encoder.encode("data: [DONE]\n\n"));
      controller.close();
    },
  });
  return new Response(body, { headers: { "content-type": "text/event-stream" } });
}

export default async function localProvider({ magpie }: Input) {
  return {
    config(config: { provider: Record<string, unknown> }) {
      config.provider[id] = { name: "Local demo", api: baseURL, npm };
    },
    provider: {
      id,
      async models(_info: unknown, { auth }: { auth?: Auth }) {
        if (!auth || !magpie.option(id, "show")) return {};
        const name = seat(auth);
        return {
          [`demo-${name}`]: {
            name: `Demo ${name}`, api: { id: `native-${name}`, url: baseURL, npm },
            serviceTiers: ["priority", { id: "ultrafast" }],
          },
        };
      },
    },
    auth: {
      provider: id,
      methods: [{ type: "api", label: "Fixture key" }],
      options: [{ key: "show", label: "Show demo models", default: true, filtersModels: true }],
      async loader(getAuth: GetAuth) {
        return {
          baseURL,
          async fetch(url: string, init: RequestInit) {
            const name = seat(await getAuth());
            init.signal?.throwIfAborted();
            if (url !== `${baseURL}/chat/completions` || init.method !== "POST" ||
                typeof init.body !== "string" || JSON.parse(init.body).model !== `native-${name}`) {
              throw new Error("Unexpected fixture request");
            }
            return reply(name);
          },
        };
      },
      async usage(getAuth: GetAuth) {
        const name = seat(await getAuth());
        return { plan: `demo-${name}`, windows: [
          { name: "wallet", balance: name === "a" ? 0 : 9, unit: "credits" },
          { name: "daily", used: 0 }, { name: "status", display: "unknown" },
        ] };
      },
      async checkin(getAuth: GetAuth) {
        return { outcome: seat(await getAuth()) === "a" ? "done" : "claimed" };
      },
    },
  };
}
