import { expect, test } from "bun:test";
import { Sandbox } from "./hosts.ts";

const source = `export default ({client})=>({
  auth: {
    provider:'local', single:true,
    methods:[{type:'oauth',prompts:[{type:'text',key:'uid'}],authorize:inputs=>({method:'auto', callback:()=>({
      type:'success', uid:inputs.uid, accountId:inputs.name, access:'fixture-private-access', refresh:'fixture-private-refresh',
      __moepieSeat:'injected', expires:1
    })})}],
    same(a,b){return !('__moepieSeat' in a || '__moepieSeat' in b) && a.uid===b.uid},
    refresh(old){return {access:('__moepieSeat' in old)?'leaked':'refreshed',expires:4102444800000,__moepieSeat:'injected'}},
    async usage(get) {
      const old=await get();
      if('__moepieSeat' in old) throw Error('exposed');
      await client.auth.set({id:'local',body:{...old,accountId:'renamed',__moepieSeat:'injected'}});
      return { plan: '__moepieSeat' in await get()?'leaked':'ok' };
    }
  },
  provider: {id:'local',models(_, {auth}) {return { [auth && '__moepieSeat' in auth?'exposed':'visible']:{} }} }
})`;

test("a reused first slot cannot recycle a pin or accept a late write, and hooks cannot read or assign the nonce", async () => {
  await using s = new Sandbox();
  s.plugin("local",source);
  let h=await s.host(), id=1;
  const target = {provider:"local", account:"", binding:"", proxy:"direct"};
  async function login(uid:string) {
    h.send({v:"1",id:++id,method:"authorize",params:{...target,index:0,inputs:{uid,name:"demo"}}});
    h.send({v:"1",id:++id,method:"callback",handle:(await h.until("challenge")).handle,reply:"auto"});
    h.send({v:"1",id:++id,method:"commitLogin",handle:(await h.until("prepared")).handle});
    expect((await h.until("saved")).account).toBe("local");
  }
  async function list() {
    h.send({v:"1",id:++id,method:"providers"});
    const row=(await h.until("providers")).providers[0]!;
    expect(row.models.map(m=>m.id)).toEqual(["visible"]);
    const account=row.accounts[0]!;
    expect(account.seat).toMatch(/^[a-f0-9]{32}$/);
    const saved=s.read().local;
    expect(saved.access).toBe("refreshed");
    expect(saved.__moepieSeat).toMatch(/^[a-f0-9-]{36}$/);
    expect(JSON.stringify(h.seen)).not.toContain(saved.__moepieSeat);
    return account;
  }
  await login("first");
  const first=await list(), nonce=s.read().local.__moepieSeat;
  const signout = async (binding:string) => {
    h.send({v:"1",id:++id,method:"signOut",params:{...target,account:"local",binding}});
  };
  h.send({v:"1",id:++id,method:"usage",params:{...target,account:"local",binding:first.binding}});
  expect((await h.until("usage")).reading.plan).toBe("ok");
  const renamed=await list();
  expect(renamed.accountId).toBe("renamed");
  expect(renamed.seat).toBe(first.seat);
  await login("first");
  expect((await list()).seat).toBe(first.seat);
  expect(s.read().local.__moepieSeat).toBe(nonce);
  h.send({v:"1",id:++id,method:"shutdown"}); await h.stopped();
  h=await s.host();
  const reloaded=await list();
  expect(reloaded.seat).toBe(first.seat);
  expect(reloaded.binding).not.toBe(first.binding);
  await login("second");
  const second=await list();
  expect(second.seat).not.toBe(first.seat);
  const snapshot=s.read();
  await signout(reloaded.binding);
  expect((await h.until("error")).code).toBe("account_changed");
  expect(s.read()).toEqual(snapshot);
  await signout(second.binding); await h.until("ack");
  expect(s.read()).toEqual({});
  await login("second");
  const recreated=await list();
  expect([second.seat,first.seat]).not.toContain(recreated.seat);
  expect(recreated.accountId).toBe(second.accountId);
  h.send({v:"1",id:++id,method:"shutdown"}); await h.stopped();
});
