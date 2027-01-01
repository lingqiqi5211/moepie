import { expect, test } from "bun:test";
import { readFileSync } from "node:fs";

// Exercise the formatter the gateway embeds, without evaluating the rest of the page.
const page = new URL("../../crates/moepie-gateway/src/own/keypage.html", import.meta.url);
const declarations = readFileSync(page, "utf8").match(/^const sh = .+;$/gm);
if (declarations?.length !== 1) throw new Error("Expected one sh formatter on /me");
const sh: (value: string) => string = new Function(`${declarations[0]}\nreturn sh;`)();

// Inside single quotes fish consumes a backslash before a quote or another
// backslash. The closing quote of the argument counts too.
const samples = [
  ["empty", "", "''"],
  ["ordinary backslash", "目录\\模型 A", String.raw`'目录\模型 A'`],
  ["apostrophe", "a'b", String.raw`'a'\''b'`],
  ["backslash before an apostrophe", "a\\'b", String.raw`'a'\\''\''b'`],
  ["two backslashes", "a\\\\b", String.raw`'a'\\'\b'`],
  ["trailing backslash", "key\\", String.raw`'key'\\''`],
] as const;

for (const [name, value, expected] of samples) {
  test(`/me curl quoting: ${name}`, () => {
    expect(sh(value)).toBe(expected);
  });
}
