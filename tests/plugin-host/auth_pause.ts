// Preload only in the paused Bun. Each wrapper delegates to the original OS
// operation. No clock, lock ownership, data or return value is substituted.
import { mock } from "bun:test";
import * as fs from "node:fs";
import { resolve } from "node:path";

const disk = { ...fs };
const file = resolve("plugin-auth.json");
const point = process.env.MOEPIE_TEST_PAUSE;
let paused = false;

function pause(at: string) {
  if (paused || point !== at || !disk.existsSync(file + ".lock")) return;
  paused = true;
  disk.writeFileSync("paused", at, { flag: "wx" });
  const end = performance.now() + 30_000;
  while (!disk.existsSync("release")) {
    if (performance.now() >= end) throw new Error("writer was never released");
    Bun.sleepSync(5);
  }
}

mock.module("node:fs", () => ({
  ...disk,
  readFileSync: new Proxy(disk.readFileSync, {
    apply(read, receiver, args) {
      const data = Reflect.apply(read, receiver, args);
      if (args[0] === file) pause("read");
      return data;
    },
  }),
  openSync: new Proxy(disk.openSync, {
    apply(open, receiver, args) {
      if (String(args[0]).startsWith(file + ".bak.") && args[1] === "wx") pause("backup");
      return Reflect.apply(open, receiver, args);
    },
  }),
  renameSync: new Proxy(disk.renameSync, {
    apply(rename, receiver, args) {
      if (args[1] === file) pause("replace");
      return Reflect.apply(rename, receiver, args);
    },
  }),
}));
