import { expect, test } from "bun:test";
import { Sandbox } from "./hosts.ts";

test("sign-in and shape advice stay separate from the headers and response bytes", async () => {
  await using box = new Sandbox();
  box.plugin("hints", `export default () => ({auth:{provider:'local', loader:async()=>({baseURL:'https://local.invalid',
    fetch: async url => new Response('unchanged', {status:url.endsWith('/ok')?200:401,headers:{
      'X-Magpie-Sign-In':url.endsWith('/ok')?'EXPIRED':'Kept', 'X-Magpie-Shape-Refused':'1',
      'X-Magpie-Unknown':'fixture-private', 'x-visible':'yes', 'x-goog-api-key':'fixture-private'
    }})
  })}})`);
  const h = await box.host();
  for (const id of [2, 3]) {
    h.send({ v:"1", id, method:"fetch", window:524288, params: { provider:"local", model:"m", proxy:"direct", session:"",
      method:"POST", path:id === 2 ? "/deny" : "/ok", account:"", headers:{} } });
    const head = await h.until("head");
    expect(head.signIn).toBe(id === 2 ? "kept" : "expired");
    expect(!!head.shapeRefused).toBe(id === 2);
    expect(Object.keys(head.headers).filter(k => k.startsWith("x-"))).toEqual(["x-visible"]);
    expect(Buffer.from((await h.until("chunk")).data, "base64").toString()).toBe("unchanged");
    await h.until("end");
  }
  h.send({v:"1", id:4, method:"shutdown"}); await h.stopped();
});
