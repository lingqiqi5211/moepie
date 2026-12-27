import { expect, test } from "bun:test";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { resolve } from "node:path";
import type { Fetch, FromHost, ToHost } from "../../plugin-host/src/wire.ts";

const source = `export default ({magpie}) => ({
  auth: {provider: 'local', loader: async () => ({baseURL:'https://local.invalid', fetch: async (url, init) => {
    if (url.endsWith('/fail')) throw new Error('fixture-private');
    if (url.endsWith('/echo')) return new Response(init.body, {headers:{'authorization':'fixture-private','set-cookie':'fixture-private'}});
    const note = key => magpie.load('local', {[key]: 1});
    init.signal.addEventListener('abort', () => note('aborted'));
    return new Response(new ReadableStream({
      start(c) { c.enqueue(new Uint8Array(600000)); },
      cancel() { note('cancelled'); }
    }));
  }})}
})`;
const params: Fetch = { provider: "local", account: "", model: "model", method: "POST", path: "/stall", session: "", headers: {}, proxy: "direct" };
const fetch = { v: "1", id: 2, method: "fetch", params, window: 524288 } as const;

async function run(react: (frame: FromHost, send: (msg: ToHost) => void) => void) {
  const cwd = mkdtempSync(resolve(tmpdir(), "provider-test-"));
  const target = resolve(cwd, "fixture.ts");
  writeFileSync(target, source);
  const entry = resolve(import.meta.dir, "../../plugin-host/src/main.ts");
  const proc = Bun.spawn([process.execPath, "--no-install", entry], {
    cwd, stdin: "pipe", stdout: "pipe", stderr: "pipe", env: {
      HOME: cwd, USERPROFILE: cwd, XDG_CONFIG_HOME: cwd, TMPDIR: cwd, TEMP: cwd, TMP: cwd,
      SystemRoot: process.env.SystemRoot, PATH: process.env.PATH, BUN_DISABLE_TELEMETRY: "1",
    },
  });
  const timer = setTimeout(() => proc.kill(), 5000);
  const logs = new Response(proc.stderr).text();
  const send = (msg: ToHost) => { proc.stdin.write(JSON.stringify(msg) + "\n"); void proc.stdin.flush(); };
  try {
    send({ v: "1", id: 1, method: "init", params: { directory: cwd, config: {}, plugins: [{ spec: "fixture", target }],
      providerOptions: {}, prefer: {}, heavyMb: 0, serial: false } });
    let pending = "";
    for await (const bytes of proc.stdout) {
      const lines = (pending + Buffer.from(bytes).toString()).split("\n");
      pending = lines.pop()!;
      for (const line of lines) {
        expect(line.includes("fixture-private")).toBe(false);
        react(JSON.parse(line), send);
      }
    }
    expect(pending).toBe("");
    expect(await proc.exited).toBe(0);
    expect(await logs).not.toContain("fixture-private");
  } finally {
    clearTimeout(timer);
    if (proc.exitCode == null) proc.kill();
    await proc.exited;
    rmSync(cwd, { recursive: true, force: true, maxRetries: 20 });
  }
}

test("a full window permits other RPCs, returns exact credit and cancels the reader and signal", async () => {
  let spent = 0;
  const notes: string[] = [];
  await run((f, send) => {
    if (f.type === "initialized") send(fetch);
    if (f.type === "chunk") {
      const size = Buffer.from(f.data, "base64").length;
      expect(size).toBeLessThanOrEqual(65536);
      spent += size + 2048;
      if (spent === 524288) send({ v: "1", id: 3, method: "providers" });
      if (spent > 524288) {
        expect(spent).toBe(524288 + 2049);
        send({ v: "1", id: 2, method: "abort" });
        send({ v: "1", id: 2, method: "abort" });
      }
    }
    if (f.type === "providers") {
      expect(f.providers[0]?.id).toBe("local");
      send({ v: "1", id: 2, method: "credit", n: 2048 });
      send({ v: "1", id: 4, method: "ping" });
    }
    if (f.type === "pong") {
      expect(spent).toBe(524288);
      send({ v: "1", id: 2, method: "credit", n: 1 });
    }
    if (f.type === "load") {
      notes.push(...Object.keys(f.loads));
      if (notes.length === 2) send({ v: "1", id: 5, method: "shutdown" });
    }
  });
  expect(notes.sort()).toEqual(["aborted", "cancelled"]);
}, 8000);

test("upload acknowledgements cover exact bytes, reject offset gaps and ignore late blocks", async () => {
  const data = Buffer.from([255, 0, 128]).toString("base64");
  const upload = { v: "1", id: 2, method: "upload", data, offset: 0 } as const;
  const seen: number[] = [];
  const errors: string[] = [];
  let body = "";
  await run((f, send) => {
    if (f.type === "initialized") {
      send({ ...fetch, params: { ...params, path: "/echo" }, bodyBytes: 6 });
      send(upload);
      send({ ...fetch, id: 3, bodyBytes: 3 });
      send({ ...upload, id: 3, offset: 1 });
      send({ ...upload, id: 3 });
      send({ ...fetch, id: 4, params: { ...params, path: "/fail" } });
    }
    if (f.type === "received") {
      seen.push(f.nextOffset);
      if (f.nextOffset === 3) send({ ...upload, offset: 3 });
    }
    if (f.type === "chunk") body += f.data;
    if (f.type === "error") { expect(f.reason).toBeNull(); errors.push(f.code); }
    if (f.type === "end") send({ v: "1", id: 5, method: "shutdown" });
  });
  expect(seen).toEqual([3, 6]);
  expect(body).toBe(data + data);
  expect(errors.sort()).toEqual(["interrupted", "invalid_request"]);
}, 8000);
