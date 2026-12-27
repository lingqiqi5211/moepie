import { expect, test } from "bun:test";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { resolve } from "node:path";
import type { Fetch, FromHost, ToHost } from "../../plugin-host/src/wire.ts";

const source = `export default ({magpie}) => ({
  provider: { id: 'local', async models() {
    if (magpie.option('local','wait')) { magpie.load('local', {waiting:1}); return new Promise(() => {}); }
    return { model: { api: { id:'native' }, serviceTiers:['priority'] } };
  } },
  auth: {provider: 'local', options:[{key:'wait',label:'Wait'}], loader: async () => ({baseURL:'https://local.invalid', fetch: async (url, init) => {
    if (url.endsWith('/fail')) throw new Error('fixture-private');
    if (url.endsWith('/broken')) return new Response(new ReadableStream({start(c) {c.error(new Error('fixture-private'))}}));
    if (url.endsWith('/oversize')) return new Response('no', {headers:{'x-large':'x'.repeat(65536)}});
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

test("a stuck model hook holds neither option changes nor a sibling request", async () => {
  const lists: number[] = [];
  let body = "";
  await run((f, send) => {
    if (f.type === "initialized") send({ v: "1", id: 2, method: "setProviderOptions", options: {local: {wait: true}} });
    if (f.type === "optionsSet") send({ v: "1", id: f.id + 1, method: "providers" });
    if (f.type === "load" && f.loads.waiting) send({ ...fetch, id: 4, params: { ...params, path: "/echo" }, body: "YQ==" });
    if (f.type === "chunk") body += f.data;
    if (f.type === "end") {
      send({ v: "1", id: 3, method: "abort" });
      send({ v: "1", id: 5, method: "setProviderOptions", options: {} });
    }
    if (f.type === "providers") {
      lists.push(f.id);
      expect(f.providers[0]?.models[0]?.apiId).toBe("native");
      expect(f.providers[0]?.models[0]?.serviceTiers).toEqual(["priority"]);
      send({ v: "1", id: 7, method: "shutdown" });
    }
  });
  expect(lists).toEqual([6]);
  expect(body).toBe("YQ==");
}, 8000);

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

test("cancelled and malformed uploads never run fetch, including a late final block", async () => {
  const upload = { v: "1", id: 2, method: "upload", data: "YQ==", offset: 0 } as const;
  const errors: number[] = [];
  const seen: number[] = [];
  await run((f, send) => {
    if (f.type === "initialized") {
      send({ ...fetch, bodyBytes: 2 });
      send(upload);
    }
    if (f.type === "received") {
      seen.push(f.nextOffset);
      send({ v: "1", id: 2, method: "abort" });
      send({ ...upload, offset: 1 });
      send({ ...fetch, id: 3, bodyBytes: 536870913 });
      send({ ...fetch, id: 4, bodyBytes: 1 });
      send({ ...upload, id: 4, data: "YWI=" });
      send({ ...fetch, id: 5, body: "a==" });
      send({ ...fetch, id: 6, bodyBytes: 2 });
      send({ ...upload, id: 6, data: "YQ==!" });
      send({ v: "1", id: 7, method: "ping" });
    }
    if (f.type === "error") { expect(f.code).toBe("invalid_request"); errors.push(f.id); }
    if (f.type === "head" || f.type === "chunk" || f.type === "end") throw new Error("unexpected vendor call");
    if (f.type === "pong") send({ v: "1", id: 8, method: "shutdown" });
  });
  expect(seen).toEqual([1]);
  expect(errors.sort()).toEqual([3, 4, 5, 6]);
}, 8000);

test("oversize head and interrupted body fail independently and keep errors private", async () => {
  const heads: number[] = [];
  const failed: number[] = [];
  await run((f, send) => {
    if (f.type === "initialized") {
      send({ ...fetch, params: { ...params, path: "/broken" } });
      send({ ...fetch, id: 3, params: { ...params, path: "/oversize" } });
    }
    if (f.type === "head") heads.push(f.id);
    if (f.type === "error") {
      expect(f.reason).toBeNull();
      expect(f.code).toBe("interrupted");
      failed.push(f.id);
      if (failed.length === 2) send({ v: "1", id: 4, method: "providers" });
    }
    if (f.type === "providers") send({ v: "1", id: 5, method: "shutdown" });
    if (f.type === "end") throw new Error("broken stream reported success");
  });
  expect(heads).toEqual([2]);
  expect(failed.sort()).toEqual([2, 3]);
}, 8000);
