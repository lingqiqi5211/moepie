import { expect, spyOn, test } from "bun:test";
import { contextOf, history, type Model } from "../../plugin-host/src/pi-input.ts";

const model: Model = { id: "local-model", api: "local-api", provider: "local-provider" };
const image = (source: object) => ({ type: "image", source });
const user = (...content: object[]) => ({ role: "user", content });
const context = (...messages: object[]) => contextOf({ messages }, model, history("fixture", model), new AbortController().signal);

test("Pi rejects a remote image before requesting anything", async () => {
  const fetch = spyOn(globalThis, "fetch").mockResolvedValue(new Response("fixture"));
  try {
    const result = await context(user(image({ type: "url", url: "https://fixture.invalid/example.png" })))
      .then(() => "accepted", () => "rejected");
    expect({ result, reads: fetch.mock.calls.length }).toEqual({ result: "rejected", reads: 0 });
  } finally {
    fetch.mockRestore();
  }
});

test("Pi bounds decoded inline images across user and tool result messages", async () => {
  const twelveMiB = "A".repeat(16 << 20);
  const first = image({ type: "base64", media_type: "image/png", data: twelveMiB });
  const second = image({ type: "url", url: `data:image/png;base64,${twelveMiB}` });
  await expect(context(user(first, { type: "tool_result", tool_use_id: "tool", content: [second] })))
    .rejects.toThrow("inline images exceed 20 MiB");
});

test("Pi accepts bounded inline base64 and data URL images", async () => {
  const out = await context(user(image({ type: "base64", media_type: "image/png", data: "AA==" }),
    image({ type: "url", url: "data:image/jpeg;base64,AA==" })));
  expect((out.messages as {content: object[]}[])[0]!.content).toEqual([
    { type: "image", data: "AA==", mimeType: "image/png" },
    { type: "image", data: "AA==", mimeType: "image/jpeg" },
  ]);
});
