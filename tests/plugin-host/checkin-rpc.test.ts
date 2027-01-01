import { expect, test } from "bun:test";
import { createHash } from "node:crypto";
import { existsSync } from "node:fs";
import { resolve } from "node:path";
import { checkinBinding } from "../../plugin-host/src/checkin-binding.ts";
import { valid } from "../../plugin-host/src/pipes.ts";
import { Sandbox } from "./hosts.ts";

test("private tags follow the exact old UTF-8 key and the selected owner", () => {
  const spec = "@magpie-community/opencode-qoder-auth";
  const saved = { uid: " 合成 ", __moepiePackage: spec };
  const tag = createHash("sha256").update("moepie legacy checkin key\nqoder-cn| 合成 ").digest("hex");
  expect(checkinBinding(spec, "qoder-cn#b", saved, undefined, () => {}))
    .toEqual({ kind: "legacy", tag, runnable: true });
  expect(checkinBinding("unrelated", "qoder-cn#b", saved, undefined, () => {})).toBeUndefined();
  for (const spec of ["unrelated", "@magpie-community/opencode-qoder-auth-extra", "@magpie-community/opencode-qoder-auth@latest"]) {
    expect(checkinBinding(spec, "qoder-cn#b", { uid: saved.uid }, undefined, () => {})).toBeUndefined();
  }
  const hook = checkinBinding(spec, "qoder-cn#b", { ...saved, accountId: "North" }, () => {}, () => {});
  expect(hook?.kind).toBe("hook");
  expect(checkinBinding(spec, "qoder-cn#b", { uid: saved.uid }, undefined, () => {}))
    .toEqual({ kind: "legacy", tag, runnable: true });
  expect(checkinBinding(spec, "qoder-cn#b", { ...saved, __moepiePackage: "other" }, undefined, () => {})).toBeUndefined();
});

test("legacyCheckin admits the existing target and a digest only", () => {
  const params = { provider: "qoder-cn", account: "qoder-cn#b", binding: "fixture", proxy: "direct" };
  const frame = { v: "1", id: 3, method: "legacyCheckin", params, tag: "a".repeat(64) };
  expect(valid(frame)).toBe(true);
  expect(valid({ ...frame, tag: "qoder-cn|synthetic" })).toBe(false);
  for (const extra of [{ url: "fixture" }, { headers: {} }, { body: "{}" }, { campaignId: "activity" }]) {
    expect(valid({ ...frame, ...extra })).toBe(false);
    expect(valid({ ...frame, params: { ...params, ...extra } })).toBe(false);
  }
});

test("a refresh changing the owner stops before invoking the check-in hook", async () => {
  await using box = new Sandbox();
  box.plugin("local", `export default () => ({auth:{
    provider:'local', methods:[{type:'oauth'}],
    refresh(){ return {access:'fixture-private-new', expires:Date.now()+86400000, uid:'new'}; },
    async checkin(){ await Bun.write(new URL('invoked', import.meta.url), '1'); return {outcome:'claimed'}; }
  }})`);
  box.save({local:{type:"oauth", uid:"original", accountId:"shared", access:"fixture-private-old",
    refresh:"fixture-private-refresh", expires:1}});
  const host = await box.host();
  host.send({v:"1", id:2, method:"providers", inventory:true});
  const [seat] = (await host.until("providers")).providers[0]!.accounts;
  const params = {provider:"local", account:"local", binding:seat!.binding, proxy:"direct"};
  host.send({v:"1", id:3, method:"checkin", params});
  const reply = await host.until("error", "checkin");
  expect(reply).toMatchObject({type:"error", id:3, code:"account_changed"});
  expect(box.read().local.uid).toBe("new");
  host.send({v:"1", id:4, method:"shutdown"});
  await host.stopped();
  expect(existsSync(resolve(box.dir, "invoked"))).toBe(false);
});

for (const provider of ["minimax-code", "minimax-code-global"]) {
  test(`${provider} binds the owner and a nonempty realUserID or uid to its loader`, () => {
    const owner = "@magpie-community/opencode-minimax-auth";
    const saved = { realUserID: "user", uid: "other", __moepiePackage: owner };
    const tag = createHash("sha256").update(`moepie legacy checkin key\n${provider}|user`).digest("hex");
    const run = { kind: "legacy", tag, runnable: true } as const;
    expect(checkinBinding(owner, provider, saved, undefined, () => {})).toEqual(run);
    expect(checkinBinding(owner + "@1.0.0", provider, { ...saved, realUserID: "", uid: "user" }, undefined, () => {}))
      .toEqual(run);
    expect(checkinBinding(owner, provider, saved, undefined, undefined)).toEqual({ ...run, runnable: false });
    for (const identity of [{}, { uid: "" }, { uid: "", realUserID: "" }, { uid: 123 }]) {
      expect(checkinBinding(owner, provider, identity, undefined, () => {})).toBeUndefined();
    }
    expect(checkinBinding(owner, provider, { ...saved, __moepiePackage: "other" }, undefined, () => {})).toBeUndefined();
    expect(checkinBinding(owner, provider, saved, null, () => {})).toBeUndefined();
    expect(checkinBinding(owner, provider, { ...saved, accountId: "user" }, () => {}, () => {}))
      .toEqual({ kind: "hook", tag });
  });

  for (const native of [false, true]) {
    test(`${provider} rejects an unrelated loader ${native ? "and runs its own hook" : "without a hook"}`, async () => {
      await using sandbox = new Sandbox();
      sandbox.plugin("synthetic", `export default () => ({auth:{
        provider:${JSON.stringify(provider)},
        async loader(){ console.error("fixture-private-loader"); throw new Error("fixture-private-loader"); },
        ${native ? `async checkin(get){
          const saved = await get();
          return {outcome:"claimed", credit: saved.key === "fixture-private-b" ? 7 : 0,
            rawIdentity:saved.uid, rawCredential:saved.key, rotatedBinding:"invented"};
        },` : ""}
      }})`);
      sandbox.save({
        [provider]: { type: "api", key: "fixture-private-a", uid: "synthetic-identity-a" },
        [`${provider}#b`]: { type: "api", key: "fixture-private-b", uid: "synthetic-identity-b" },
      });
      const host = await sandbox.host();
      host.send({ v: "1", id: 2, method: "providers", inventory: true });
      const seat = (await host.until("providers")).providers[0]!.accounts[1]!;
      const params = { provider, account: seat.key, binding: seat.binding, proxy: "direct" };
      host.send({ v: "1", id: 3, method: "legacyCheckin", params, tag: "a".repeat(64) });
      expect(await host.until("error", "legacyCheckin")).toMatchObject({ type: "error", id: 3, code: "unsupported", reason: null });

      host.send({ v: "1", id: 4, method: "checkin", params });
      if (native) {
        expect((await host.until("checkin")).reward).toEqual({ outcome: "claimed", credit: 7, streak: 0, until: "" });
      } else {
        expect(await host.until("error", "checkin")).toMatchObject({ type: "error", id: 4, code: "unsupported", reason: null });
      }
      host.send({ v: "1", id: 5, method: "shutdown" });
      await host.stopped();
      expect(JSON.stringify(host.seen)).not.toContain("synthetic-identity");
    });
  }
}
