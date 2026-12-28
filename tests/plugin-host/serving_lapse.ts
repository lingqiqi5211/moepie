import { existsSync, unlinkSync, writeFileSync } from "node:fs";
import { join } from "node:path";

type Credential = { accountId: string; key?: string; access?: string };

export default function fixture({ directory }: { directory: string }) {
  const id = "example-local";
  const baseURL = "https://example.invalid/v1";
  const marked = (name: string) => existsSync(join(directory, name));
  const port = process.env.MAGPIE_ADDR?.split(":").pop();
  if (port) writeFileSync(join(directory, `lapse-host-${port}`), String(process.pid));
  return {
    config(config: { provider: Record<string, unknown> }) {
      config.provider[id] = { npm: "@ai-sdk/openai-compatible", api: baseURL };
    },
    provider: {
      id,
      async models(_: unknown, { auth }: { auth?: Credential }) {
        if (!auth) return {};
        if (auth.key === "synthetic-public") return { "free-2": {} };
        if (auth.accountId === "other" && marked("list-hold-other")) {
          writeFileSync(join(directory, "list-other-held"), "1");
          for (let i = 0; i < 1600 && !marked("list-other-release"); i++) await Bun.sleep(5);
          if (!marked("list-other-release")) throw new Error("synthetic fixture timed out");
        }
        for (const said of ["expired", "renewed", "kept"]) {
          if (auth.accountId === "person" && (marked(`list-${said}`) || (port && marked(`list-${said}-${port}`)))) {
            writeFileSync(join(directory, "list-said-reached"), "1");
            if (port) writeFileSync(join(directory, `list-${said}-reached-${port}`), "1");
            throw Object.assign(new Error("synthetic-list-error"), { signIn: said });
          }
        }
        return { [`${auth.accountId === "person" ? "saved" : "other"}-1`]: {} };
      },
    },
    auth: {
      provider: id,
      methods: marked("login-api") ? [{ type: "api" }]
        : [{ type: "api", keyless: true, authorize: () => ({ type: "success", key: "synthetic-public" }) }],
      refresh() {
        if (marked("refresh-refused")) {
          throw Object.assign(new Error("synthetic-refresh-error"), { signIn: "expired" });
        }
        return { access: "synthetic-renewed", refresh: "synthetic-rotated", expires: 4102444800000 };
      },
      same(next: Credential, previous: Credential) {
        return next.key === previous.key;
      },
      async loader(get: () => Promise<Credential>) {
        const credential = await get();
        return { baseURL, apiKey: credential.key ?? credential.access, async fetch(_: string, init: RequestInit) {
          const model = JSON.parse(String(init.body)).model;
          if (credential.accountId === "other" && marked("http-crash-once")) {
            unlinkSync(join(directory, "http-crash-once"));
            process.exit(7);
          }
          if (credential.accountId === "person" && model === "saved-1") {
            writeFileSync(join(directory, "http-saved-reached"), "1");
            if (marked("http-kept")) return Response.json({ error: { message: "invalid_api_key" } },
              { status: 401, headers: { "x-magpie-sign-in": "kept" } });
            if (marked("http-model")) return Response.json({ error: { message: "The model does not exist or you do not have access to it." } }, { status: 401 });
            if (marked("http-expired")) {
              writeFileSync(join(directory, "http-expired-reached"), "1");
              return Response.json({ error: { message: "invalid_api_key" } }, { status: 401 });
            }
            if (marked("http-hold")) {
              writeFileSync(join(directory, "http-held"), "1");
              for (let i = 0; i < 2400 && !marked("http-release"); i++) {
                init.signal?.throwIfAborted();
                await Bun.sleep(5);
              }
              if (!marked("http-release")) throw new Error("synthetic fixture timed out");
              if (marked("http-throw-expired")) {
                const error = new Error("synthetic-fetch-error");
                if (marked("http-throw-issued")) throw error;
                writeFileSync(join(directory, "http-throw-issued"), "1");
                throw Object.assign(error, { signIn: "expired" });
              }
              return Response.json({ error: { message: "sign-in advisory" } },
                { status: 403, headers: { "x-magpie-sign-in": "expired" } });
            }
            if (marked("http-hold-success")) {
              writeFileSync(join(directory, "http-success-held"), "1");
              for (let i = 0; i < 2400 && !marked("http-success-release"); i++) {
                init.signal?.throwIfAborted();
                await Bun.sleep(5);
              }
              if (!marked("http-success-release")) throw new Error("synthetic fixture timed out");
              if (marked("http-explicit-renewed")) {
                return Response.json({ error: { message: "sign-in advisory" } },
                  { status: 403, headers: { "x-magpie-sign-in": "renewed" } });
              }
            }
          }
          if (credential.key === "synthetic-public" && marked("http-expired")) {
            writeFileSync(join(directory, "public-expired-reached"), "1");
            return Response.json({ error: { message: "signed out" } },
              { status: 403, headers: { "x-magpie-sign-in": "expired" } });
          }
          return Response.json({ model, choices: [{ index: 0, message: { role: "assistant", content: model }, finish_reason: "stop" }] });
        } };
      },
    },
  };
}
