import { expect, test } from "bun:test";
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { Sandbox } from "./hosts.ts";

type Choice = {
  name: string; specs: string[]; winner: number; prefer?: string;
  failed?: number; bound?: string; excluded?: number[];
};

// Rust checks the same declarations against the plugin index allowed to finish a save.
const cases: Choice[] = JSON.parse(readFileSync(join(import.meta.dir, "ownership.json"), "utf8"));
for (const row of cases) test(`provider ownership: ${row.name}`, async () => {
  const winner = row.specs[row.winner];
  if (!winner) throw new Error(`Invalid winner in ${row.name}`);
  await using box = new Sandbox();
  box.save({ demo: { type: "api", key: "fixture-private-demo", __moepiePackage: row.bound } });
  const before = readFileSync(box.file);
  for (const [index, spec] of row.specs.entries()) {
    // The target is always a separate file in this sandbox, even for package specs.
    const path = join(box.dir, `plugin-${index}.ts`);
    writeFileSync(path, `export default () => ({
      auth: { provider: 'demo', usage: async get => ({ plan: (await get()).key === 'fixture-private-demo' ? 'owner-${index}' : 'missing' }) },
      provider: { id: 'demo', models: () => ({ 'model-${index}': {} }) },
      ${index === row.failed ? "config() { throw Error('fixture config'); }" : ""}
    });`);
    box.register(spec, path);
  }
  const host = box.start(9000, false, undefined, row.prefer ? { demo: row.prefer } : {});
  const init = await host.until("initialized");
  expect(init.plugins.map(p => [p.spec, p.ok, p.provides])).toEqual(row.specs.map((spec, i) => [
    spec, i !== row.failed, i === row.failed || row.excluded?.includes(i) ? [] : ["demo"],
  ]));
  host.send({ v: "1", id: 2, method: "providers" });
  const providers = (await host.until("providers")).providers;
  expect(providers).toHaveLength(1);
  const provider = providers[0]!;
  expect(provider.accounts.map(seat => seat.key)).toEqual(["demo"]);
  const params = { provider: "demo", account: "demo", binding: provider.accounts[0]!.binding, proxy: "direct" } as const;
  host.send({ v: "1", id: 3, method: "usage", params });
  const plan = (await host.until("usage")).reading.plan;
  host.send({ v: "1", id: 4, method: "shutdown" });
  await host.stopped();
  expect(readFileSync(box.file)).toEqual(before);
  expect([provider.spec, provider.models.map(m => m.id), plan]).toEqual([
    winner, [`model-${row.winner}`], `owner-${row.winner}`,
  ]);
}, 12000);
