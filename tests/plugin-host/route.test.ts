import { expect, test } from "bun:test";
import { routedFetch, through } from "../../plugin-host/src/route.ts";
import { Sandbox } from "./hosts.ts";

const privateProxy = "http://u:fixture-private@127.0.0.1";

test("real loopback requests bypass the proxy and lose internal headers, including those on a Request", async () => {
  const served: string[] = [];
  const vendor = Bun.serve({ hostname: "127.0.0.1", port: 0, fetch(req) {
    served.push(new URL(req.url).pathname);
    return Response.json([...req.headers.keys()].filter(k => k.startsWith("x-")));
  } });
  const proxy = Bun.serve({ hostname: "127.0.0.1", port: 0, fetch() {
    served.push("wrong"); return new Response("wrong");
  } });
  try {
    const route = `${privateProxy}:${proxy.port}`;
    const headers = { "X-Magpie-Work-Dir": "fixture-private", "X-Magpie-Work-Git": "git", "X-Magpie-Fallback": "1",
      "X-Magpie-Conversation": "internal", "X-Visible": "ok" };
    const send = routedFetch(fetch);
    const url = new URL("/local", vendor.url);
    for (const fn of [() => send(url, { headers }), () => send(new Request(url.href, { headers }))]) {
      const res = await through(route, fn);
      expect(await res.json()).toEqual(["x-visible"]);
    }
    expect(served).toEqual(["/local", "/local"]);
  } finally { await Promise.all([vendor.stop(true), proxy.stop(true)]); }
});

test("route selection is isolated across async login, refresh, models, quota and loader hooks", async () => {
  await using box = new Sandbox();
  const module = new URL("../../plugin-host/src/route.ts", import.meta.url).href;
  // No outbound sockets. Record which option Bun would receive, with operations
  // interleaved and no access to the host's process-wide network settings.
  box.plugin("local", `
    import { routedFetch } from ${JSON.stringify(module)};
    const proxy = '${privateProxy}';
    globalThis.fetch = routedFetch(async (input, init) => new Response(init?.proxy ?? 'inherited'));
    export default ({magpie}) => {
      const check = async expected => {
        await Bun.sleep(expected ? 3 : 7);
        const got = await fetch('https://vendor.invalid/').then(r=>r.text());
        if (got !== expected) throw Error('fixture-private');
        if (await fetch('http://[::1]/').then(r=>r.text()) !== '') throw Error('fixture-private');
      };
      const route = () => magpie.account('local') === 'local' ? proxy : '';
      return {
        provider: { id:'local', async models() {await check(route());return { demo:{} };} },
        auth:{provider:'local',methods:[{type:'oauth',async authorize(){
          await check(proxy);
          return {method:'auto', async callback(){await check(proxy);return {type:'success',access:'fixture-private'};}};
        }}],
        async refresh(){await check(route());return {type:'success',access:'updated',refresh:'fixture-private',expires:Date.now()+9999999};},
        async usage(){await check(route());return {plan:'ok'};},
        async checkin(){await check(route());return {outcome:'done'};},
        async loader(){await check(route());return {baseURL:'https://vendor.invalid',async fetch(){await check(route());return new Response(null);}};}}
      };
    }`);
  const oauth = { type: "oauth", access: "old", refresh: "fixture-private", expires: 1 };
  box.save({ local: oauth, "local#b": oauth });
  const h = await box.host();
  h.send({ v: "1", id: 2, method: "authorize", params: { provider: "local", proxy: privateProxy, account: "", binding: "", inputs: {}, index: 0 } });
  const { handle } = await h.until("challenge");
  h.send({ v: "1", id: 3, method: "providers", proxies: { local: { "": privateProxy, "local#b": "direct" } } });
  const p = (await h.until("providers")).providers[0]!;
  expect(p.accounts.map(a => a.fellBack)).toEqual([false, false]);
  expect(box.read().local.access).toBe("updated");
  expect(box.read()["local#b"].access).toBe("updated");
  let id = 4;
  const [a, b] = p.accounts.map(row => ({ provider: "local", account: row.key, binding: row.binding,
    proxy: row.key === "local" ? privateProxy : "direct" }));
  h.send({ v: "1", id: id++, method: "usage", params: a! });
  h.send({ v: "1", id: id++, method: "usage", params: b! });
  for (let n=0;n<2;n++) expect((await h.until("usage")).reading.plan).toBe("ok");
  h.send({ v: "1", id: id++, method: "callback", handle, reply: "auto" });
  h.send({ v: "1", id: id++, method: "checkin", params: b! });
  await h.until("prepared");
  if (!h.seen.some(f => f.type === "checkin")) await h.until("checkin");
  expect(h.seen.some(f=> f.type === "checkin" && f.reward.outcome === "done")).toBe(true);
  for (const target of [a!, b!]) h.send({ v: "1", id: id++, method: "fetch", window: 524288,
    params: { ...target, session: "", headers: {}, model: "demo", method: "POST", path: "/chat" } });
  await h.until("end"); await h.until("end");
  h.send({ v: "1", id: id++, method: "usage", params: { ...a!, proxy: "bogus:fixture-private" } });
  expect((await h.until("error")).code).toBe("proxy");
  h.send({ v: "1", id, method: "shutdown" }); await h.stopped();
});
