import { expect, test } from "bun:test";
import { routedFetch, through } from "../../plugin-host/src/route.ts";

const headers = { "x-api-key": "synthetic", "x-goog-api-key": "synthetic", "authorization": "Bearer synthetic" };
const send = routedFetch(fetch);

test("an SDK request cannot carry headers or a body across a redirect to a different port", async () => {
  let arrivals = 0;
  const second = Bun.serve({ hostname: "127.0.0.1", port: 0, fetch() { arrivals++; return new Response(); } });
  const first = Bun.serve({ hostname: "127.0.0.1", port: 0, fetch(req) {
    const code = Number(new URL(req.url).pathname.slice(1));
    return Response.redirect(second.url.href, code);
  } });
  try {
    for (const server of [first, second]) expect([3425, 3430]).not.toContain(server.port);
    for (const code of [301, 302, 303, 307, 308]) {
      const url = new URL(String(code), first.url);
      const init = { method: "POST", body: "synthetic-body", headers };
      await expect(through("direct", () => send(url, init))).rejects.toThrow();
      await expect(through("", () => send(new Request(url.href, { ...init, redirect: "follow" })))).rejects.toThrow();
      const manual = await through("direct", () => send(url, { ...init, redirect: "manual" }));
      expect(manual.status).toBe(code);
      await manual.body?.cancel();
      await expect(through("direct", () => send(new Request(url.href, { redirect: "error", headers })))).rejects.toThrow();
    }
    expect(arrivals).toBe(0);
  } finally { await Promise.all([first.stop(true), second.stop(true)]); }
});

test("same-origin relative redirects preserve GET, HEAD and replayable 307, and clear POST entities on 303", async () => {
  const seen: string[] = [];
  const server = Bun.serve({ hostname: "127.0.0.1", port: 0, async fetch(req) {
    const path = new URL(req.url).pathname;
    if (path !== "/ok") return new Response("intermediate", { status: Number(path.slice(-3)), headers: { location: "../ok#fragment" } });
    seen.push([req.method, req.headers.get("x-api-key"), await req.text(), req.headers.get("content-type")].join(":"));
    return new Response(null);
  } });
  try {
    expect([3425, 3430]).not.toContain(server.port);
    const url = new URL("a/307", server.url);
    for (const method of ["GET", "HEAD"]) {
      const r = await through("direct", () => send(new Request(url.href, { headers, method })));
      expect(r.redirected).toBe(true);
      expect(r.url).toBe(new URL("ok", server.url).href);
    }
    const init = { method: "POST", body: "data", headers: { ...headers, "content-type": "application/json" } };
    await through("direct", () => send(url, init));
    await through("direct", () => send(new Request(new URL("a/303", server.url).href, init)));
    await expect(through("direct", () => send(new Request(url.href, init)))).rejects.toThrow();
    expect(seen).toEqual(["GET:synthetic::", "HEAD:synthetic::", "POST:synthetic:data:application/json", "GET:synthetic::"]);
  } finally { await server.stop(true); }
});

test("redirect cleanup, cancellation, proxy precedence, userinfo, scheme and hop limit", async () => {
  for (const [location, expected] of [["http://test.invalid/new",1],["https://name@test.invalid/",1],["/loop",10],["/stop",1]] as const) {
    const cancel = new AbortController();
    let sent = 0, closed = 0;
    const fake = routedFetch(Object.assign(async (_: unknown, init?: Parameters<typeof fetch>[1]) => {
      expect(init && "proxy" in init && init.proxy).toBe("explicit");
      expect(init?.redirect).toBe("manual");
      sent++;
      return new Response(new ReadableStream({ cancel() {
        closed++;
        if (location === "/stop") cancel.abort();
      } }), { status: 308, headers: { location } });
    }, { preconnect: fetch.preconnect }));
    await expect(through("direct", () => fake("https://test.invalid/", { proxy:"explicit", signal:cancel.signal }))).rejects.toThrow();
    expect([sent,closed]).toEqual([expected,expected]);
  }
});
