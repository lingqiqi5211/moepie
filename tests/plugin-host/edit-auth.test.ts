import { expect, test } from "bun:test";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";

const moduleUrl = pathToFileURL(resolve(import.meta.dir, "../../plugin-host/src/auth.ts")).href;

function isolated(source: string) {
  const cwd = mkdtempSync(resolve(tmpdir(), "plugin-edit-"));
  try {
    const proc = Bun.spawnSync([process.execPath, "--no-install", "-e", `
      import assert from 'node:assert/strict';
      import {existsSync, writeFileSync, readFileSync, readdirSync, unlinkSync} from 'node:fs';
      const {authFile: file, readAuth, editAuth, changeAuth} = await import(${JSON.stringify(moduleUrl)});
      const backup = file + '.bak';
      const before = { p: { uid: 'old', extra: [1] }, 'p#2': { uid: 'other', extra: [2] } };
      const bytes = Buffer.from(JSON.stringify(before) + '\\r\\n');
      ${source}
      assert.equal(existsSync(file + '.lock'), false);
    `], { cwd, timeout: 4000, env: {
      HOME: cwd, USERPROFILE: cwd, TMPDIR: cwd, TMP: cwd, TEMP: cwd, XDG_CONFIG_HOME: cwd,
      SystemRoot: process.env.SystemRoot, BUN_DISABLE_TELEMETRY: "1",
    } });
    expect(proc.stderr.toString()).toBe("");
    expect(proc.exitCode).toBe(0);
  } finally { rmSync(cwd, { recursive: true, force: true, maxRetries: 20 }); }
}

test("trusted decisions see a disposable snapshot and commit just one slot", () => isolated(`
  writeFileSync(file, bytes);
  readAuth()['p#2'].extra.push('ignored');
  assert.equal(editAuth(all => {
    all['p#2'].extra.push('ignored');
    return { id: 'p', body: {...all.p, uid:'new'}, result: 123 };
  }), 123);
  assert.deepEqual(readAuth(), {...before, p:{...before.p, uid:'new'}});
  assert.deepEqual(readFileSync(backup), bytes);
  changeAuth('p', { toJSON() { assert.equal(existsSync(file + '.lock'), false); return {uid:'done'}; } });
  assert.equal(readAuth().p.uid, 'done');
`));

test("pure refusal, throwing decision and failed read leave damage untouched and unlock", () => isolated(`
  const damage = Buffer.from([0xff, 0x20]);
  writeFileSync(backup, bytes);
  assert.deepEqual(readAuth(), {});
  assert.equal(editAuth(() => ({result:false})), false);
  assert.equal(existsSync(file), false);
  writeFileSync(file, damage);
  assert.deepEqual(readAuth(), before);
  assert.equal(editAuth(all => ({result:all.p.uid})), 'old');
  assert.throws(() => editAuth(() => { throw new Error('fixture-private'); }), {message:'Cannot update saved sign-ins'});
  assert.equal(existsSync(file + '.lock'), false);
  assert.deepEqual(readFileSync(file), damage);
  assert.deepEqual(readFileSync(backup), bytes);
  assert.equal(readdirSync('.').some(p => p.includes('.bad-')), false);
  writeFileSync(backup, damage);
  assert.throws(readAuth, {message:'Cannot read saved sign-ins'});
  assert.throws(() => editAuth(() => ({id:'p',result:true})), {message:'Cannot read saved sign-ins'});
  assert.deepEqual(readFileSync(file), damage);
`));

test("a same-value edit deliberately repairs the primary and preserves the backup", () => isolated(`
  const damage = Buffer.from([0, 0, 0]);
  writeFileSync(file, damage);
  writeFileSync(backup, bytes);
  assert.equal(editAuth(all => ({id:'p',body:all.p,result:true})),true);
  assert.deepEqual(JSON.parse(readFileSync(file)),before);
  assert.deepEqual(readFileSync(backup),bytes);
  const bad = readdirSync('.').filter(p => p.includes('.bad-'));
  assert.equal(bad.length,1);
  assert.deepEqual(readFileSync(bad[0]),damage);
  unlinkSync(file);
  assert.deepEqual(readAuth(),{});
`));
