import { expect, test } from "bun:test";
import type { FromHost, ToHost } from "../../plugin-host/src/wire";

test("the shared host reports partial startup, cancellation and renewal before exit", async () => {
  const messages = [
    {
      v: "1", id: 1, method: "init",
      params: {
        plugins: [
          { spec: "demo", target: "/plugins/demo", options: { mode: "fast" } },
          { spec: "other", target: "/plugins/other" },
        ],
        directory: "/data", config: {}, prefer: {}, providerOptions: { demo: { free: false } },
        serial: false, heavyMb: 256,
      },
    },
    { v: "1", id: 1, type: "progress", index: 0, phase: "import", done: false },
    { v: "1", id: 1, type: "progress", index: 1, phase: "import", done: false },
    { v: "1", id: 1, type: "progress", index: 0, phase: "import", done: true },
    { v: "1", id: 1, method: "expire", index: 1, phase: "import" },
    { v: "1", id: 1, type: "progress", index: 1, phase: "import", done: true },
    { v: "1", id: 1, type: "initialized", plugins: [
      { spec: "demo", provides: ["demo"], ok: true, reason: null },
      { spec: "other", provides: [], ok: false, reason: "import timed out" },
    ] },
    { v: "1", type: "load", provider: "demo", account: "demo#2", loads: { small: 31.5, large: -1 } },
    { v: "1", id: 2, method: "setProviderOptions", options: { demo: { free: true } } },
    { v: "1", id: 2, type: "optionsSet" },
    { v: "1", id: 3, method: "setProviderOptions", options: {} },
    { v: "1", id: 3, method: "abort" },
    { v: "1", id: 3, type: "error", code: "cancelled", reason: null },
    { v: "1", id: 4, method: "ping" },
    { v: "1", id: 4, type: "pong" },
    { v: "1", type: "renewing", count: 1 },
    { v: "1", type: "heavy", count: 279 },
    { v: "1", id: 5, method: "shutdown" },
    { v: "1", type: "renewing", count: 0 },
    { v: "1", id: 5, type: "stopped" },
  ] satisfies (ToHost | FromHost)[];
  const fixture = await Bun.file(new URL("./wire.ndjson", import.meta.url)).text();
  expect(fixture.trimEnd().split(/\r?\n/).map(line => JSON.parse(line))).toEqual(messages);
});
