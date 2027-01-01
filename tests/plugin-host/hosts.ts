import { expect } from "bun:test";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { resolve } from "node:path";
import type { AuthReserved, AuthResult, FromHost, Plugin, ToHost } from "../../plugin-host/src/wire.ts";
import { AuthPeer, type AuthFrame } from "./auth-peer.ts";

export type Request = Exclude<ToHost, AuthReserved | AuthResult>;
export type Reply = Exclude<FromHost, AuthFrame>;

export function connect(cwd: string, publicOnly = false, env: Record<string, string> = {},
    entry = resolve(import.meta.dir, "../../plugin-host/src/main.ts")) {
  const child = Bun.spawn([process.execPath, "--no-install", "--no-env-file", entry], {
    cwd, stdin: "pipe", stdout: "pipe", stderr: "pipe", env: {
      MOEPIE_PLUGIN_PUBLIC_ONLY: publicOnly ? "1" : "0",
      HOME: cwd, USERPROFILE: cwd, XDG_CONFIG_HOME: cwd, TMPDIR: cwd, TEMP: cwd, TMP: cwd,
      SystemRoot: process.env.SystemRoot, PATH: process.env.PATH, BUN_DISABLE_TELEMETRY: "1",
      ...env,
    },
  });
  function write(frame: ToHost) {
    child.stdin.write(JSON.stringify(frame) + "\n");
    void child.stdin.flush();
  }
  const auth = new AuthPeer(cwd, write, publicOnly);
  return { child, auth, frames: frames(child.stdout, auth), send(frame: Request) { auth.request(frame); write(frame); } };
}

async function* frames(out: ReadableStream<Uint8Array>, auth: AuthPeer) {
  const decoder = new TextDecoder("utf-8", { fatal: true });
  let pending = "";
  for await (const chunk of out) {
    const lines = (pending + decoder.decode(chunk, { stream: true })).split("\n");
    pending = lines.pop()!;
    for (const line of lines) {
      let frame: FromHost;
      try { frame = JSON.parse(line); }
      catch { throw new Error("Invalid host JSON"); }
      if (!frame || frame.v !== "1" || typeof frame.type !== "string") throw new Error("Invalid host frame");
      if (auth.incoming(frame)) continue;
      expect(line).not.toContain("fixture-private");
      yield frame as Reply;
    }
  }
  expect(pending + decoder.decode()).toBe("");
}

class Host {
  private readonly connection: ReturnType<typeof connect>;
  private readonly errors: Promise<string>;
  private readonly done: Promise<void>;
  private readonly timer: ReturnType<typeof setTimeout>;
  private update = Promise.withResolvers<void>();
  private failure?: unknown;
  private reported = false;
  private ended = false;
  private next = 0;
  readonly seen: Reply[] = [];

  constructor(cwd: string, plugins: Plugin[], timeout: number, publicOnly: boolean,
      options: { entry?: string; prefer?: Record<string, string> }) {
    this.connection = connect(cwd, publicOnly, {}, options.entry);
    this.timer = setTimeout(() => this.connection.child.kill(), timeout);
    this.errors = new Response(this.connection.child.stderr).text();
    this.done = this.collect();
    this.send({ v: "1", id: 1, method: "init", params: {
      plugins, directory: cwd, config: {}, providerOptions: {}, prefer: options.prefer ?? {}, serial: false, heavyMb: 0,
    } });
  }
  get pid() { return this.connection.child.pid; }
  get auth() { return this.connection.auth; }
  stderr() { return this.errors; }
  send(msg: Request) { this.connection.send(msg); }

  private async collect() {
    try {
      for await (const frame of this.connection.frames) {
        this.seen.push(frame);
        this.update.resolve();
        this.update = Promise.withResolvers<void>();
      }
    } catch (error) {
      this.failure = error;
      this.connection.child.kill();
    } finally {
      this.auth.close();
      this.ended = true;
      this.update.resolve();
    }
  }

  private checkFailure() {
    if (this.failure && !this.reported) {
      this.reported = true;
      throw this.failure;
    }
  }

  async until<T extends Reply["type"]>(...types: T[]) {
    for (let i = 0; i < 100; i++) {
      while (this.next === this.seen.length && !this.ended) await this.update.promise;
      this.checkFailure();
      const frame = this.seen[this.next++];
      if (!frame) break;
      if (types.some(type => frame.type === type)) return frame as Reply & { type: T };
      if (frame.type === "error") throw new Error(`Unexpected host error: ${frame.code}`);
    }
    throw new Error(`Missing host frame: ${types.join(" or ")}`);
  }
  async stopped() {
    await this.until("stopped");
    await this.done;
    this.checkFailure();
    expect(this.next).toBe(this.seen.length);
    expect(await this.connection.child.exited).toBe(0);
    expect(await this.errors).not.toContain("fixture-private");
  }
  async close() {
    clearTimeout(this.timer);
    if (this.connection.child.exitCode == null) this.connection.child.kill();
    await this.connection.child.exited;
    await this.done;
    expect(await this.errors).not.toContain("fixture-private");
    this.checkFailure();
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
  start(timeout = 9000, publicOnly = false, entry?: string, prefer?: Record<string, string>) {
    const host = new Host(this.dir, this.plugins, timeout, publicOnly, { entry, prefer });
    this.children.push(host);
    return host;
  }
  async host(timeout = 9000, publicOnly = false, failed: string[] = []) {
    const h = this.start(timeout, publicOnly);
    const started = await h.until("initialized");
    expect(started.plugins.filter(p => !p.ok).map(p => p.spec)).toEqual(failed);
    return h;
  }
  async [Symbol.asyncDispose]() {
    const closed = await Promise.allSettled(this.children.map(h => h.close()));
    rmSync(this.dir, { recursive: true, force: true, maxRetries: 20 });
    for (const result of closed) if (result.status === "rejected") throw result.reason;
  }
}
