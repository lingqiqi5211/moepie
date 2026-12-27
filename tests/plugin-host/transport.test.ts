import { expect, test } from "bun:test";
import { Sandbox } from "./hosts.ts";

test("SDK, loader, request and chat headers apply in order on the pinned native model and proxy", async () => {
  await using box = new Sandbox();
  box.save({ local: { type:"api", key:"fixture-private-key" } });
  box.plugin("sdk", `export default ({magpie}) => {
    let count = 0;
    return {
      config(c) { c.provider.local = {api:'https://provider.invalid',models:{alias:{id:'native',provider:{api:'https://model.invalid/v1',npm:'@ai-sdk/anthropic'}}}}; },
      auth:{provider:'local',methods:[{type:'api'}],loader:async (get,info)=>{
        count++;
        if(!info.models.alias || (await get()).type!=='api') throw Error('bad');
        return { baseURL:count === 1 ? 'https://loader.invalid/' : 'https://loader.invalid/v1',
          headers:{'x-order':'loader','x-input':'loader'},
          async fetch(url, init) {
            magpie.load('local',{sent:1});
            const h=init.headers;
            return Response.json({url,count,format:typeof init.body,
              key:h.get('x-api-key')==='fixture-private-key', google:h.get('x-goog-api-key')==='fixture-private-key',
              auth:h.get('authorization')==='Bearer fixture-private-key', conversation:h.has('x-magpie-conversation'),
              session:h.get('x-session'),model:h.get('x-model'),order:h.get('x-order'),input:h.get('x-input'),work:h.get('x-magpie-work-dir')});
          }};
      }},
      'chat.headers':async ({sessionID,message},out)=>{
        out.headers={'x-session':sessionID,'x-model':message.model.modelID,'x-order':'chat'};
      }
    };
  }`);
  const h = await box.host();
  h.send({v:"1",id:2,method:"providers"});
  const { binding } = (await h.until("providers")).providers[0]!.accounts[0]!;
  let id=2;
  const send = (path:string, npm?:string, proxy="direct") => h.send({v:"1",id:++id,method:"fetch",window:524288,
    body: npm ? "/w==" : "e30=", params: {provider:"local",account:"local",binding,model:"alias",session:"chosen",path,proxy,method:"POST",
      ...(npm ? {sdk:{npm,apiId:"native",base:"",url:"https://model.invalid/v1"}} : {}),
      headers:{"x-order":"request","x-input":"request","X-Magpie-Conversation":"wrong","X-Magpie-Work-Dir":"cwd",
        Authorization:"fixture-private-other", "X-Api-Key":"fixture-private-other"}} });
  const reply = async () => {
    const part = await h.until("chunk"); await h.until("end");
    return JSON.parse(Buffer.from(part.data,"base64").toString());
  };
  send("/v1/messages?raw=1");
  expect(await reply()).toEqual({url:"https://loader.invalid/v1/messages?raw=1",count:1,format:"string",key:true,auth:false,
    google:false,conversation:false,session:"chosen",model:"native",order:"chat",input:"request",work:"cwd"});
  send("/v1internal:streamGenerateContent", "@ai-sdk/google");
  expect(await reply()).toMatchObject({url:"https://loader.invalid/models/native:streamGenerateContent?alt=sse",count:1,google:true,format:"object"});
  send("https://loader.invalid/outside", "@ai-sdk/openai");
  expect(await reply()).toMatchObject({url:"https://loader.invalid/outside",count:1,auth:true});
  for (const path of ["https://other.invalid/", "//other.invalid/", "https://user@loader.invalid/path", "http://loader.invalid/", "/\\other.invalid"]) {
    send(path);
    expect((await h.until("error")).code).toBe("invalid_request");
  }
  send("/messages", "@ai-sdk/google-vertex/anthropic", "");
  expect(await reply()).toMatchObject({url:"https://loader.invalid/v1/messages",count:2,key:true});
  expect(h.seen.filter(x=>x.type==="load" && x.loads.sent)).toHaveLength(4);
  h.send({v:"1",id:++id,method:"shutdown"}); await h.stopped();
});

test("the built-in fetch uses the model, provider or SDK base and strips work hints before loopback", async () => {
  const seen: string[] = [];
  const vendor = Bun.serve({ hostname:"127.0.0.1", port:0, fetch(req) {
    const h = req.headers;
    if (h.get("authorization") !== "Bearer fixture-private-local" || [...h.keys()].some(k => k.startsWith("x-magpie-"))) return new Response(null, {status:403});
    const url = new URL(req.url);
    if (url.pathname.endsWith("/redirect")) return Response.redirect(new URL("/forbidden", url).href, 307);
    seen.push(url.pathname);
    return new Response(null, {status:204});
  } });
  try {
    await using box = new Sandbox();
    const root = vendor.url.origin;
    box.save({ local: {type:"api",key:"fixture-private-local"}, other: {type:"api",key:"fixture-private-local"} });
    box.plugin("local", `export default () => ({config(c){c.provider.local={api:'${root}/provider'}},auth:{provider:'local',methods:[{type:'api'}]}})`);
    box.plugin("other", `export default () => ({auth:{provider:'other',methods:[{type:'api'}]}})`);
    const h=await box.host();
    h.send({v:"1",id:2,method:"providers"});
    const { providers }=await h.until("providers");
    for(const id of [3,4,5]) {
      const provider=id===5?"other":"local";
      const binding=providers.find(p=>p.id===provider)!.accounts[0]!.binding;
      h.send({v:"1",id,method:"fetch",window:524288,params:{provider,account:provider,binding,model:"m",session:"",method:"POST",proxy:"direct",
        path:"/v1/chat/completions",headers:{"x-magpie-work-dir":"fixture-private","x-magpie-fallback":"1"},
        sdk:{npm:"@ai-sdk/openai-compatible",apiId:"m",url:id===3 ? root+"/model":"",base:root+"/sdk"}}});
      expect((await h.until("head")).status).toBe(204); await h.until("end");
    }
    const local = providers.find(p => p.id === "local")!.accounts[0]!;
    h.send({ v:"1", id:6, method:"fetch", window:524288, params: { provider:"local",account:"local",binding:local.binding,
      model:"m",session:"",method:"POST",proxy:"direct",path:"/redirect",headers:{} } });
    expect((await h.until("head")).status).toBe(307); await h.until("end");
    expect(seen).toEqual(["/model/chat/completions","/provider/chat/completions","/sdk/chat/completions"]);
    h.send({v:"1",id:7,method:"shutdown"});await h.stopped();
  } finally { await vendor.stop(true); }
});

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
