import { expect } from "bun:test";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { resolve } from "node:path";
import type { FromHost, Plugin, ToHost } from "../../plugin-host/src/wire.ts";

function spawn(cwd: string, publicOnly: boolean) {
  return Bun.spawn([process.execPath, "--no-install", resolve(import.meta.dir, "../../plugin-host/src/main.ts")], {
    cwd, stdin: "pipe", stdout: "pipe", stderr: "pipe", env: {
      MOEPIE_PLUGIN_PUBLIC_ONLY: publicOnly ? "1" : "0",
      HOME: cwd, USERPROFILE: cwd, XDG_CONFIG_HOME: cwd, TMPDIR: cwd, TEMP: cwd, TMP: cwd,
      SystemRoot: process.env.SystemRoot, PATH: process.env.PATH, BUN_DISABLE_TELEMETRY: "1",
    },
  });
}

async function* frames(out: ReadableStream<Uint8Array>) {
  const decoder = new TextDecoder("utf-8", { fatal: true });
  let pending = "";
  for await (const chunk of out) {
    const lines = (pending + decoder.decode(chunk, { stream: true })).split("\n");
    pending = lines.pop()!;
    for (const line of lines) {
      expect(line).not.toContain("fixture-private");
      yield JSON.parse(line) as FromHost;
    }
  }
  expect(pending + decoder.decode()).toBe("");
}

class Host {
  private readonly process: ReturnType<typeof spawn>;
  private readonly errors: Promise<string>;
  private readonly reader: ReturnType<typeof frames>;
  private readonly timer: ReturnType<typeof setTimeout>;
  readonly seen: FromHost[] = [];
  constructor(cwd: string, plugins: Plugin[], timeout: number, publicOnly: boolean) {
    this.process = spawn(cwd, publicOnly);
    this.timer = setTimeout(() => this.process.kill(), timeout);
    this.errors = new Response(this.process.stderr).text();
    this.reader = frames(this.process.stdout);
    this.send({ v: "1", id: 1, method: "init", params: {
      plugins, directory: cwd, config: {}, providerOptions: {}, prefer: {}, serial: false, heavyMb: 0,
    } });
  }
  get pid() { return this.process.pid; }
  send(msg: ToHost) {
    this.process.stdin.write(JSON.stringify(msg) + "\n");
    void this.process.stdin.flush();
  }
  async until<T extends FromHost["type"]>(type: T) {
    for (let i = 0; i < 100; i++) {
      const item = await this.reader.next();
      if (item.done) break;
      const frame = item.value;
      this.seen.push(frame);
      if (frame.type === type) return frame as Extract<FromHost, { type: T }>;
      if (frame.type === "error") throw new Error(`Unexpected host error: ${frame.code}`);
    }
    throw new Error(`Missing host frame: ${type}`);
  }
  async stopped() {
    await this.until("stopped");
    expect((await this.reader.next()).done).toBe(true);
    expect(await this.process.exited).toBe(0);
    expect(await this.errors).not.toContain("fixture-private");
  }
  async close() {
    clearTimeout(this.timer);
    if (this.process.exitCode == null) this.process.kill();
    await this.process.exited;
  }
}

export class Sandbox {
  readonly dir = mkdtempSync(resolve(tmpdir(), "provider-host-"));
  readonly file = resolve(this.dir, "plugin-auth.json");
  private readonly children: Host[] = [];
  private readonly plugins: Plugin[] = [];
  save(data: unknown) { writeFileSync(this.file, JSON.stringify(data) + "\n"); }
  read(suffix = "") { return JSON.parse(readFileSync(this.file + suffix, "utf8")); }
  plugin(spec: string, source?: string) {
    const target = resolve(source ? this.dir : import.meta.dir, `${spec}.ts`);
    if (source) writeFileSync(target, source);
    this.register(spec, target);
  }
  register(spec: string, target: string) { this.plugins.push({ spec, target }); }
  async host(timeout = 9000, publicOnly = false, failed: string[] = []) {
    const h = new Host(this.dir, this.plugins, timeout, publicOnly);
    this.children.push(h);
    const started = await h.until("initialized");
    expect(started.plugins.filter(p => !p.ok).map(p => p.spec)).toEqual(failed);
    return h;
  }
  async [Symbol.asyncDispose]() {
    await Promise.all(this.children.map(h => h.close()));
    rmSync(this.dir, { recursive: true, force: true, maxRetries: 20 });
  }
}
