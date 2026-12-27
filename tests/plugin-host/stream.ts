// A real Bun fixture. All responses and pending operations are in memory.
export default ({ magpie }: { magpie: { load(id: string, values: Record<string, number>): void } }) => ({
  auth: {
    provider: "local",
    loader: async () => ({
      baseURL: "https://local.invalid",
      async fetch(url: string, init: RequestInit) {
        const path = new URL(url).pathname;
        const note = (key: string) => magpie.load("local", { [key]: 1 });
        note("asked");
        if (path === "/throw") throw new Error("fixture-private");
        if (path === "/exit") process.exit(1);
        if (path === "/upload") {
          const text = typeof init.body === "string" ? init.body : "";
          return new Response(`${text.length}-${text.at(-1)}`);
        }
        if (path === "/hang") {
          note("waiting");
          init.signal?.addEventListener("abort", () => note("detached"));
          return new Promise<Response>(() => {});
        }
        if (path === "/stall") {
          init.signal?.addEventListener("abort", () => note("aborted"));
          return new Response(new ReadableStream({
            start(c) { c.enqueue(new Uint8Array([7])); },
            cancel() { note("cancelled"); },
          }));
        }
        const body = new Uint8Array(600000).fill(97);
        return new Response(body, { status: 201, headers: { "x-safe": "yes", "set-cookie": "fixture-private" } });
      },
    }),
  },
});
