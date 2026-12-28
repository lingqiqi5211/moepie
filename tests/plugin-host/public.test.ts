import { expect, test } from "bun:test";
import { readFileSync, readdirSync, writeFileSync } from "node:fs";
import { Sandbox } from "./hosts.ts";

test("public-only generations use a memory key, never a saved slot or an interactive method", async () => {
  await using s = new Sandbox();
  const damaged = Buffer.from([255, 254, 123]);
  writeFileSync(s.file, damaged);
  writeFileSync(s.file + ".bak", damaged);
  for (const [id, methods] of [
    ["open", "[api]"], ["mixed", "[api,{type:'oauth'}]"], ["empty", "[]"], ["interactive", "[{...api,prompts:[{key:'key'}]}]"],
    ["other", "[{...api,authorize:()=>({type:'success',provider:'foreign',key:'wrong'})}]"],
  ]) {
    s.plugin(id!, `export default ({client,magpie})=>{
      const id='${id}';
      const api={type:'api',keyless:true,authorize(){magpie.load(id,{called:1});return {type:'success',key:'fixture-private-public'}}};
      return {auth:{provider:id,methods:${methods},loader:async get=>({baseURL:'https://local.invalid',fetch:async()=>{
        let blocked=false;
        try { await client.auth.set({id,body:{type:'api',key:'bad'}}) } catch { blocked=true }
        return Response.json({ok:(await get()).key==='fixture-private-public',blocked});
      }})},provider:{id,models:(_, {auth})=>({[auth?.key==='fixture-private-public'?'public':'absent']:{}})}};
    }`);
  }
  const host = await s.host(9000, true);
  host.send({v:"1",id:2,method:"providers"});
  const {providers} = await host.until("providers");
  const rows = providers.filter(p=>p.accounts.length);
  expect(rows.map(p=>p.id)).toEqual(["open"]);
  expect(rows[0]!.models.map(m=>m.id)).toEqual(["public"]);
  expect(host.seen.filter(f=>f.type==="load")).toHaveLength(1);
  const slot = rows[0]!.accounts[0]!;
  expect(slot).toMatchObject({ key:"open",type:"api",public:true,seat:"" });
  const params = { provider:"open",account:"open",proxy:"direct",binding:slot.binding };
  host.send({v:"1",id:3,method:"fetch",window:524288,body:"e30=",params:{...params,model:"public",session:"",path:"/v1/chat/completions",method:"POST",headers:{}}});
  const chunk = await host.until("chunk");
  expect(JSON.parse(Buffer.from(chunk.data,"base64").toString())).toEqual({ok:true,blocked:true});
  await host.until("end");
  host.send({v:"1",id:4,method:"signOut",params});
  expect((await host.until("error")).code).toBe("invalid_state");
  host.send({v:"1",id:5,method:"shutdown"}); await host.stopped();
  expect(readFileSync(s.file)).toEqual(damaged);
  expect(readFileSync(s.file+".bak")).toEqual(damaged);
  expect(readdirSync(s.dir).filter(n=>n.startsWith("plugin-auth"))).toHaveLength(2);
});
