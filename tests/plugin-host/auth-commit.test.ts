import { expect, test } from "bun:test";
import { existsSync, unlinkSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { Sandbox } from "./hosts.ts";

const original = { local: { type: "oauth", accountId: "local", access: "fixture-private-old", refresh: "fixture-private-refresh", expires: 1 } };

test("a renewal waiting to save keeps the live host responsive and survives shutdown", async () => {
  await using box = new Sandbox();
  box.save(original);
  box.plugin("local", `import {existsSync} from 'node:fs';
    export default ({magpie}) => ({auth:{provider:'local', async refresh() {
      magpie.load('local',{started:1});
      while (!existsSync('release')) await Bun.sleep(5);
      magpie.load('local',{writing:1});
      return {access:'fixture-private-updated',expires:4102444800000};
    }}});`);
  const host = await box.host();
  host.send({ v: "1", id: 2, method: "providers" });
  expect((await host.until("load")).loads.started).toBe(1);
  const lock = box.file + ".lock";
  writeFileSync(lock, "fixture-external-writer", { flag: "wx" });
  try {
    writeFileSync(resolve(box.dir, "release"), "");
    expect((await host.until("load")).loads.writing).toBe(1);
    await Bun.sleep(40);
    host.send({ v: "1", id: 3, method: "ping" });
    const wait = Promise.withResolvers<undefined>();
    const timer = setTimeout(() => wait.resolve(undefined), 1200);
    try {
      expect((await Promise.race([host.until("pong"), wait.promise]))?.type).toBe("pong");
    } finally { clearTimeout(timer); }
    expect(existsSync(lock)).toBe(true);
    expect(box.read()).toEqual(original);
    host.send({ v: "1", id: 4, method: "shutdown" });
  } finally { if (existsSync(lock)) unlinkSync(lock); }
  await host.stopped();
  expect(box.read().local).toMatchObject({ access: "fixture-private-updated", expires: 4102444800000 });
  expect(box.read(".bak")).toEqual(original);
  expect(host.seen.flatMap(f => f.type === "renewing" ? [f.count] : [])).toEqual([1, 0]);
});
