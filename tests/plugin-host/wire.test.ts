import { expect, test } from "bun:test";
import type { FromHost, ToHost } from "../../plugin-host/src/wire";

test("the Rust fixture matches a host session and a cancelled startup", async () => {
  const messages = [
    {
      v: "1", id: 1, method: "init",
      params: {
        spec: "demo", target: "/plugins/demo", directory: "/data",
        options: { mode: "fast" }, providerOptions: { demo: { free: false } },
      },
    },
    { v: "1", id: 1, type: "initialized", provides: ["demo"], hasConfig: true },
    { v: "1", id: 2, method: "configure", config: { provider: {} } },
    { v: "1", id: 2, type: "configured", config: { provider: { demo: { name: "Demo" } } } },
    { v: "1", type: "load", provider: "demo", account: "demo#2", loads: { small: 31.5, large: -1 } },
    { v: "1", id: 3, method: "setProviderOptions", options: { demo: { free: true } } },
    { v: "1", id: 3, type: "optionsSet" },
    { v: "1", id: 4, method: "shutdown" },
    { v: "1", id: 4, type: "stopped" },
    {
      v: "1", id: 1, method: "init",
      params: { spec: "other", target: "/plugins/other", directory: "/data", providerOptions: {} },
    },
    { v: "1", id: 1, method: "abort" },
    { v: "1", id: 1, type: "error", code: "cancelled" },
  ] satisfies (ToHost | FromHost)[];

  const fixture = await Bun.file(new URL("./wire.ndjson", import.meta.url)).text();
  expect(fixture.trimEnd().split(/\r?\n/).map(line => JSON.parse(line))).toEqual(messages);
});
