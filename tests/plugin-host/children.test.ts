import { expect, test } from "bun:test";
import { childEnvironment, through } from "../../plugin-host/src/route.ts";
import { Sandbox } from "./hosts.ts";

// Only synthetic addresses. Check the child process, not the options object.
const probe = `
  const e = process.env;
  const http = e.HTTP_PROXY, https = e.HTTPS_PROXY;
  const pair = (h, s) => http === h && https === s && (process.platform === 'win32' ||
    (e.http_proxy === h && e.https_proxy === s));
  let result = 'unexpected';
  if (e.ALL_PROXY === 'http://mine.invalid' && !http && !https && !e.NODE_USE_ENV_PROXY) result = 'mine';
  else if (e.NODE_USE_ENV_PROXY === '0' && e.NO_PROXY === 'own.invalid' && https) result = 'custom';
  else if (e.NODE_USE_ENV_PROXY === '1') {
    const local = 'localhost,127.0.0.1,::1';
    if (pair('http://a.invalid', 'http://a.invalid') && e.NO_PROXY === local) result = 'selected';
    if (pair('http://h.invalid', 'https://s.invalid') && e.NO_PROXY === local + ',one.invalid,two.invalid' &&
        (process.platform === 'win32' || e.no_proxy === e.NO_PROXY)) result = 'global';
  } else if (pair(undefined, undefined) && !e.ALL_PROXY && !e.NO_PROXY && !e.NODE_USE_ENV_PROXY) result = 'direct';
  process.stdout.write(result);
`;
const cmd = `const cmd = [process.execPath, '--no-install', '--no-env-file', '-e', ${JSON.stringify(probe)}];`;
const global = { http: "http://h.invalid", https: "https://s.invalid", bypass: ["one.invalid", "two.invalid"] };

test("a failed relay cannot send a child direct, or block its unrelated sibling", () => {
  const broken = { ...global, http: "invalid://", httpSocks: true };
  const original = Object.freeze({ keep: "yes" });
  expect(() => through("", () => childEnvironment(original), broken)).toThrow("proxy");
  expect(() => through("socks5://127.0.0.1:1", () => childEnvironment(original))).toThrow("proxy");
  expect(through("direct", () => childEnvironment(original), broken)).toEqual(original);
  expect(through("", () => childEnvironment(original), { http: "direct", https: "direct", bypass: [] })).toEqual(original);
  const custom = { ...original, https_proxy: "http://mine.invalid" };
  expect(through("", () => childEnvironment(custom), broken)).toEqual(custom);
  const via = through("http://a.invalid", () => childEnvironment(original), broken);
  expect([via.HTTP_PROXY, via.HTTPS_PROXY]).toEqual(["http://a.invalid", "http://a.invalid"]);
  expect(childEnvironment(original)).toEqual(original);
});

test("children keep loopback, translate system exceptions and preserve explicit overrides", () => {
  const local = "localhost,127.0.0.1,::1";
  const system = { ...global, system: true, bypass: [" <local> ", "<LOCAL>", "*.corp.invalid ", "*", "127.0.0.1", "", "host"] };
  expect(through("", () => childEnvironment({}), system).NO_PROXY).toBe(local + ",.corp.invalid,host");
  for (const scheme of ["http", "https"]) {
    const single = { http: "", https: "", bypass: [], [scheme]: "a.invalid" };
    expect(through("", () => childEnvironment({}), single).NO_PROXY).toBe(local);
  }
  const inherited = { ...global, bypass: ["*.corp.invalid", "[::1]:8123", "*", "10.0.0.0/8"] };
  expect(through("", () => childEnvironment({}), inherited).NO_PROXY).toBe(local + ",*.corp.invalid,[::1]:8123,*,10.0.0.0/8");
  expect(through("a.invalid", () => childEnvironment({}), system).NO_PROXY).toBe(local);
  const custom = through("", () => childEnvironment({ no_proxy: "custom.invalid" }), system);
  expect(custom.no_proxy).toBe("custom.invalid");
  expect(custom.NO_PROXY).toBeUndefined();
  expect(through("", () => childEnvironment({}), { ...system, http: "", https: "direct" })).toEqual({});
});

test("a plugin child with a relay still reaches its local gateway directly", async () => {
  await using box = new Sandbox();
  let callbacks = 0, forwarded = 0;
  const local = Bun.serve({ hostname: "127.0.0.1", port: 0, fetch(req) {
    if (new URL(req.url).pathname !== "/api/hello") return new Response(null, { status: 404 });
    callbacks++;
    return new Response("local");
  } });
  const relay = Bun.serve({ hostname: "127.0.0.1", port: 0, fetch() {
    forwarded++;
    return new Response("relay");
  } });
  try {
    const script = `
      const get = async url => (await fetch(url, { signal: AbortSignal.timeout(3000) })).text();
      const here = await get('http://' + process.env.MAGPIE_ADDR + '/api/hello');
      const via = ${JSON.stringify(relay.url.href)};
      const configured = process.env.HTTP_PROXY === via && process.env.HTTPS_PROXY === via;
      process.stdout.write(here + (configured ? '-configured' : '-missing'));`;
    box.plugin("local", `
      export default () => ({ auth:{provider:'local'}, provider:{id:'local', async models() {
        const child = Bun.spawn([process.execPath, '--no-install', '--no-env-file', '-e', ${JSON.stringify(script)}], {
          env: { ...process.env, MAGPIE_ADDR: ${JSON.stringify(local.url.host)} }, stdout: 'pipe', stderr: 'ignore',
        });
        const model = await new Response(child.stdout).text();
        if (await child.exited) throw Error();
        return { [model]: {} };
      }} });`);
    const host = await box.host(15000);
    const via = relay.url.href;
    host.send({ v: "1", id: 2, method: "providers", global: { http: via, https: via, httpSocks: true, httpsSocks: true, bypass: [] } });
    const rows = (await host.until("providers")).providers;
    host.send({ v: "1", id: 3, method: "shutdown" });
    await host.stopped();
    expect(rows[0]!.models.map(m => m.id)).toEqual(["local-configured"]);
    expect([callbacks, forwarded]).toEqual([1, 0]);
  } finally { await Promise.all([local.stop(true), relay.stop(true)]); }
}, 18000);

test("concurrent listing hooks start children on the seat's own route", async () => {
  await using box = new Sandbox();
  box.plugin("local", `
    ${cmd}
    export default () => ({ auth: { provider: 'local' }, provider: { id: 'local', async models() {
      await Promise.resolve();
      const child = Bun.spawn(cmd, { stdout: 'pipe', stderr: 'ignore' });
      const model = await new Response(child.stdout).text();
      if ((await child.exited) !== 0 || process.env.HTTPS_PROXY || process.env.HTTP_PROXY) throw Error();
      return { [model]: {} };
    } } });
  `);
  box.save(Object.fromEntries(["local", "local#b", "local#c"].map(key => [key, { type: "api", key: "fixture-private-" + key }])));
  const host = await box.host(15000);
  const proxies = { local: { local: "a.invalid", "local#b": "", "local#c": "direct" } };
  host.send({ v: "1", id: 2, method: "providers", global, proxies });
  const rows = (await host.until("providers")).providers[0]!.accounts;
  expect(Object.fromEntries(rows.map(a => [a.key, a.models]))).toEqual({ local: ["selected"], "local#b": ["global"], "local#c": ["direct"] });
  host.send({ v: "1", id: 3, method: "shutdown" });
  await host.stopped();
}, 18000);

test("spawnSync and node child_process preserve explicit child settings and leave reused options alone", async () => {
  await using box = new Sandbox();
  box.plugin("local", `
    import { execFileSync } from 'node:child_process';
    ${cmd}
    export default () => ({ auth: { provider: 'local' }, provider: { id: 'local', async models() {
      const env = Object.freeze({ ...process.env });
      const options = Object.freeze({ cmd, env, cwd: process.cwd(), stdout: 'pipe', stderr: 'ignore' });
      const run = changes => Bun.spawnSync({ ...options, ...changes }).stdout.toString();
      const a = run({});
      const b = run({ env: { ...env, ALL_PROXY: 'http://mine.invalid' } });
      const c = run({ env: { ...env, NODE_USE_ENV_PROXY: '0', NO_PROXY: 'own.invalid' } });
      const d = execFileSync(cmd[0], cmd.slice(1), { cwd: options.cwd, env: { ...env }, encoding: 'utf8' });
      return { [[a, b, c, d].join('-')]: {} };
    } } });
  `);
  const host = await box.host(15000);
  host.send({ v: "1", id: 2, method: "providers", global });
  expect((await host.until("providers")).providers[0]!.models.map(m => m.id)).toEqual(["global-mine-custom-global"]);
  host.send({ v: "1", id: 3, method: "shutdown" });
  await host.stopped();
}, 18000);
