import { expect, test } from "bun:test";
import { mkdtempSync, rmSync, writeFileSync, readFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { resolve } from "node:path";
import { Renewals, checkEvery, heavyAfter, heldMemory } from "../../plugin-host/src/lifetime.ts";
import { valid } from "../../plugin-host/src/pipes.ts";
import type { FromHost, ToHost } from "../../plugin-host/src/wire.ts";

const entry = resolve(import.meta.dir, "../../plugin-host/src/main.ts");
async function run(files: string[], react: (frame: FromHost, write: (frame: ToHost) => void) => void, damaged = false) {
  const cwd = mkdtempSync(resolve(tmpdir(), "host-test-"));
  const auth = resolve(cwd, "plugin-auth.json");
  writeFileSync(damaged ? auth + ".bak" : auth, JSON.stringify({ old: { type: "api", key: "dummy" } }));
  if (damaged) writeFileSync(auth, Buffer.alloc(1024));
  const plugins = files.map((file, index) => {
    const target = resolve(cwd, `${index}.ts`);
    writeFileSync(target, file);
    return { spec: `plugin-${index}`, target, options: { index } };
  });
  const proc = Bun.spawn([process.execPath, "--no-install", entry], {
    cwd, stdin: "pipe", stdout: "pipe", stderr: "pipe", env: {
      HOME: cwd, USERPROFILE: cwd, TMPDIR: cwd, TMP: cwd, TEMP: cwd, XDG_CONFIG_HOME: cwd,
      SystemRoot: process.env.SystemRoot, PATH: process.env.PATH, BUN_DISABLE_TELEMETRY: "1",
      HTTP_PROXY: "http://127.0.0.1:9", HTTPS_PROXY: "http://127.0.0.1:9",
    },
  });
  const write = (msg: ToHost) => { proc.stdin.write(JSON.stringify(msg) + "\n"); void proc.stdin.flush(); };
  const timer = setTimeout(() => proc.kill(), 4000);
  const logs = new Response(proc.stderr).text();
  const frames: FromHost[] = [];
  try {
    write({ v: "1", id: 1, method: "init", params: { directory: cwd, plugins, serial: false, heavyMb: 512, prefer: { p: "plugin-0" }, config: { tag: "first" }, providerOptions: {} } });
    let pending = "";
    for await (const chunk of proc.stdout) {
      pending += Buffer.from(chunk).toString();
      const lines = pending.split("\n");
      pending = lines.pop()!;
      for (const line of lines) {
        const frame = JSON.parse(line) as FromHost;
        frames.push(frame);
        react(frame, write);
      }
    }
    expect(pending).toBe("");
    return { frames, code: await proc.exited, stderr: await logs, auth: JSON.parse(readFileSync(auth, "utf8")) };
  } finally {
    clearTimeout(timer);
    if (proc.exitCode == null) proc.kill();
    await proc.exited;
    rmSync(cwd, { recursive: true, force: true, maxRetries: 20 });
  }
}

test("shared factories and ordered config keep functions, switch ownership and old sign-ins", async () => {
  const result = await run([
    `export default async (ctx, opts) => {
      await Bun.sleep(30);
      await ctx.client.auth.set({path:{id:'other'},body:{type:'api',key:'fixture'}});
      console.log('first log'); console.warn({body:'private'});
      return { auth:{provider:'p',options:[{key:'a', label:'A',default:true}]}, config(c){c.fn=()=>c.tag+opts.index} };
    }`,
    `export default {server: ({magpie})=>({auth:{provider:'p'}, config(c){
      if(c.fn()!=='first0'||!magpie.option('p','a')) throw new Error('lost shared function');
      magpie.load('p',{large:20000,small:null},{account:'p#2'});
    }})}`,
    `export default ()=>({config(){throw new Error('bad config')}})`,
  ], (f, write) => {
    if (f.type === "initialized") write({ v: "1", method: "setProviderOptions", id: 2, options: { p: { a: false } } });
    if (f.type === "optionsSet") write({ v: "1", method: "shutdown", id: 3 });
  });
  expect(result.stderr).toContain("first log");
  expect(result.stderr).not.toContain("private");
  expect(result.frames.filter((f) => f.type === "progress").slice(0, 3).every((f) => f.type === "progress" && !f.done)).toBe(true);
  expect(result.frames).toContainEqual({ v: "1", type: "load", provider: "p", account: "p#2", loads: { large: 10000, small: -1 } });
  expect(result.frames.find((f) => f.type === "initialized")?.plugins).toEqual([
    { spec: "plugin-0", provides: ["p"], ok: true, reason: null },
    { spec: "plugin-1", provides: ["p"], ok: true, reason: null },
    { spec: "plugin-2", provides: [], ok: false, reason: "bad config" },
  ]);
  expect(result.auth).toEqual({ old: { type: "api", key: "dummy" }, other: { type: "api", key: "fixture" } });
  expect(result.frames.at(-1)).toEqual({ v: "1", id: 3, type: "stopped" });
  expect(result.code).toBe(0);
});

test("console preserves each diagnostic prefix and the lines after an oversized message", async () => {
  const result = await run([
    `export default () => {
      console.log('before\\n' + 'x'.repeat(4200000) + 'discard\\nafter');
      console.info('a'.repeat(32768) + '🌐discard\\n' + 'b'.repeat(32769) + '🌐discard');
      console.warn('界'.repeat(10925));
      console.warn('end');
      return {};
    }`,
  ], (f, write) => {
    if (f.type === "initialized") write({ v: "1", method: "shutdown", id: 2 });
  });
  expect(result.code).toBe(0);
  const lines = result.stderr.trimEnd().split("\n");
  expect(lines.map(line => Buffer.byteLength(line))).toEqual([6, 32772, 5, 32772, 32769, 32772, 3]);
  expect(lines).toEqual([
    "before", "x".repeat(32772), "after", "a".repeat(32768) + "🌐", "b".repeat(32769), "界".repeat(10924), "end",
  ]);
});

test("the shared host imports the local provider and runs its config hook", async () => {
  const example = readFileSync(resolve(import.meta.dir, "local-provider.ts"), "utf8");
  const result = await run([example, `export default ({magpie}) => ({ config(c) {
    if (c.provider['local-demo']?.name !== 'Local demo' || !magpie.option('local-demo', 'show')) {
      throw new Error('Missing provider or option');
    }
  } })`], (f, write) => {
    if (f.type === "initialized") write({ v: "1", method: "shutdown", id: 2 });
  });
  expect(result.frames.find(f => f.type === "initialized")?.plugins).toEqual([
    { spec: "plugin-0", provides: ["local-demo"], ok: true, reason: null },
    { spec: "plugin-1", provides: [], ok: true, reason: null },
  ]);
  expect(result.frames.at(-1)).toEqual({ v: "1", id: 2, type: "stopped" });
  expect(result.code).toBe(0);
});

test("a damaged auth file recovers the backup before adding a sign-in", async () => {
  const result = await run([
    `export default async ({client}) => {await client.auth.set({path:{id:'p#2'},body:{type:'oauth',refresh:'fixture'}});return {}}`,
  ], (f, write) => {
    if (f.type === "initialized") write({ v: "1", method: "shutdown", id: 2 });
  }, true);
  expect(result.code).toBe(0);
  expect(result.auth).toEqual({ old: { type: "api", key: "dummy" }, "p#2": { type: "oauth", refresh: "fixture" } });
});

test("expiry detaches an unresolved factory without removing its sibling", async () => {
  const { frames, code } = await run(["export default ()=>new Promise(()=>{})", "export default ()=>({auth:{provider:'ok'}})"], (f, write) => {
    if (f.type === "progress" && f.index === 0 && !f.done) write({ v: "1", method: "expire", id: 1, index: 0, phase: "import" });
    if (f.type === "initialized") write({ v: "1", method: "shutdown", id: 2 });
  });
  expect(frames.find((f) => f.type === "initialized")?.plugins).toEqual([
    { spec: "plugin-0", provides: [], ok: false, reason: "import timed out" },
    { spec: "plugin-1", provides: ["ok"], ok: true, reason: null },
  ]);
  expect(code).toBe(0);
});

test("shutdown waits for each distinct save, including out-of-order completion", async () => {
  const counts: number[] = [];
  const renewals = new Renewals(async (n) => { counts.push(n); });
  const a = renewals.begin(), b = renewals.begin();
  let done = false;
  const stop = renewals.close().then(() => { done = true; });
  expect(() => renewals.begin()).toThrow();
  await b();
  await b();
  expect(done).toBe(false);
  await a();
  await stop;
  expect(counts).toEqual([1, 2, 1, 0]);
});

test("RSS must remain over the limit after GC and the startup grace", () => {
  expect([checkEvery, heavyAfter]).toEqual([60000, 600]);
  let held = 700;
  let collections = 0;
  const check = (t: number, after: number) => heldMemory(256, t, () => held, () => { collections++; held = after; });
  expect(check(599, 400)).toBeUndefined();
  expect(collections).toBe(0);
  expect(check(600, 256)).toBeUndefined();
  expect(check(660, 900)).toBeUndefined();
  expect(collections).toBe(1);
  held = 700;
  expect(check(720, 500)).toBe(500);
  expect(collections).toBe(2);
});

test("Bun checks the shared request examples and rejects unknown fields", async () => {
  const lines = await Bun.file(resolve(import.meta.dir, "wire.ndjson")).text();
  for (const line of lines.trim().split("\n")) {
    const x = JSON.parse(line);
    if (!("method" in x)) continue;
    expect(valid(x)).toBe(true);
    for (const edit of [{ v: 1 }, { id: 0 }, { id: 2 ** 32 }, { extra: "" }]) expect(valid({ ...x, ...edit })).toBe(false);
  }
});
