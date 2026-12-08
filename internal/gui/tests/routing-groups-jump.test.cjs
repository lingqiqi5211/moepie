// Run with Node's test runner and Playwright on the module path; see README.md.
// Clicking a hub strategy chip or request group jump (.rt-go[data-go=...]) on
// Live routing switches to the standalone Routing groups page (#view-groups),
// clears any active group filter hiding the target row, and highlights it;
// window.newGroupWith also opens #view-groups with the drafted model.
const assert = require("node:assert/strict");
const fs = require("node:fs/promises");
const path = require("node:path");
const { test } = require("node:test");
const { chromium, webkit } = require("playwright");

const assets = path.resolve(process.env.MAGPIE_ROUTING_ASSETS || path.join(__dirname, "../assets"));
const models = [
  { id: "a/m", name: "m", providerName: "A", icon: "generic" },
  { id: "b/m", name: "m", providerName: "B", icon: "generic" },
];
const info = (ids) => ids.map((id) => ({ id, ready: true }));
const found = { id: "auto-m", name: "Model M", members: ["a/m", "b/m"], auto: true, ready: true, memberInfo: info(["a/m", "b/m"]) };
const now = Date.now();
const routes = Array.from({ length: 10 }, (_, i) => ({
  id: "r" + i, seq: i + 1, at: new Date(now - i * 60000).toISOString(), agent: "claude", asked: "group/auto-m",
  model: "a/m", provider: "a", status: 200, ms: 900, ttft: 300, in: 100, out: 20, done: true,
  group: { id: "auto-m", name: "Model M" },
}));

function serve(lang, web) {
  const state = { agents: [{ id: "claude", name: "Claude Code", path: "/test/claude", fields: [] }], profiles: [], settings: { lang, theme: "light" } };
  return async (r) => {
    const url = new URL(r.request().url());
    const json = (data) => r.fulfill({ json: data });
    if (url.pathname === "/boot.js") return r.fulfill({ contentType: "text/javascript", body: `window.bootPrefs = {lang:"${lang}",theme:"light",web:${web}};` });
    if (url.pathname === "/wails/runtime.js") return r.fulfill({ contentType: "text/javascript", body: "export const Window = {};" });
    if (url.pathname === "/api/state") return json(state);
    if (url.pathname === "/api/plugins") return json({ plugins: [] });
    if (url.pathname === "/api/gateway/trace") {
      if (url.searchParams.get("wait")) return new Promise(() => {});
      return json({ mine: true, now: new Date().toISOString(), seq: routes.length, totals: { requests: routes.length, rerouted: 0, errors: 0 }, routes });
    }
    if (url.pathname === "/api/gateway/history") return json({ cut: false, days: [], routes: [] });
    if (url.pathname === "/api/groups") return json({ models, pools: [], deciders: [], found: true, groups: [found] });
    if (url.pathname === "/api/providers") return json({ providers: [], presets: [], excluded: [], gateway: { running: true, window: true, url: "http://127.0.0.1:3999" } });
    if (url.pathname.startsWith("/api/")) return json({});
    const file = path.join(assets, url.pathname === "/" ? "index.html" : url.pathname);
    const contentType = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".svg": "image/svg+xml", ".png": "image/png" }[path.extname(file)];
    await r.fulfill({ body: await fs.readFile(file), contentType });
  };
}

for (const engine of (process.env.BROWSER ? [process.env.BROWSER] : ["chromium", "webkit"])) {
  test(`${engine} en: window.newGroupWith opens the Routing groups page`, async (t) => {
    const browser = await (engine === "webkit" ? webkit.launch() : chromium.launch({ channel: "chromium" }));
    const page = await (await browser.newContext({ viewport: { width: 1000, height: 600 }, reducedMotion: "reduce" })).newPage();
    t.after(() => browser.close());
    page.setDefaultTimeout(5000);
    page.setDefaultNavigationTimeout(60000);
    const errors = [];
    page.on("pageerror", (e) => errors.push(e.message));
    await page.route("**/*", serve("en", true));
    await page.goto("http://magpie.test/?view=routing");
    await page.locator(".rt-reqs > *").first().waitFor({ state: "attached" });
    await page.locator(".rt-group", { hasText: "Model M" }).waitFor({ state: "attached" });
    assert.equal(await page.locator("#view-routing").isVisible(), true);
    assert.equal(await page.locator("#view-groups").isVisible(), false);

    await page.evaluate(() => window.newGroupWith("a/m", "Model A"));
    await page.locator("#view-groups .rt-gedit").waitFor({ state: "visible" });
    assert.equal(await page.locator("#view-groups").isVisible(), true);
    assert.equal(await page.locator("#view-routing").isVisible(), false);
    assert.deepEqual(await page.locator(".rt-gedit .fbrow .n").allTextContents(), ["mA"]);
    assert.deepEqual(errors, []);
  });

  test(`${engine} en: clicking the hub strategy chip opens the Routing groups page and highlights the pool`, async (t) => {
    const browser = await (engine === "webkit" ? webkit.launch() : chromium.launch({ channel: "chromium" }));
    const page = await (await browser.newContext({ viewport: { width: 1000, height: 620 }, reducedMotion: "reduce" })).newPage();
    t.after(() => browser.close());
    page.setDefaultTimeout(5000);
    page.setDefaultNavigationTimeout(60000);
    const errors = [];
    page.on("pageerror", (e) => errors.push(e.message));
    const poolRoute = {
      id: "rpool", seq: 1, at: new Date(now - 5000).toISOString(), agent: "pi", asked: "codex/gpt-5",
      model: "codex/gpt-5", provider: "codex", status: 200, ms: 800, ttft: 200, in: 100, out: 20, done: true,
      order: [
        { id: "codex:a1", provider: "codex", name: "Codex", kind: "account", model: "gpt-5", routing: "" },
        { id: "codex:a2", provider: "codex", name: "Codex", kind: "account", model: "gpt-5", routing: "" },
      ],
      tries: [{ id: "codex:a1", model: "gpt-5", start: new Date(now - 5000).toISOString(), ms: 800, status: 200, done: true }],
    };
    const pool = { provider: "codex", name: "Codex", icon: "codex-color", kind: "account", routing: "", affinity: "", who: ["a1@example.com", "a2@example.com"] };
    const baseServe = serve("en", true);
    await page.route("**/*", async (r) => {
      const url = new URL(r.request().url());
      if (url.pathname === "/api/gateway/trace") {
        if (url.searchParams.get("wait")) return new Promise(() => {});
        return r.fulfill({ json: { mine: true, now: new Date().toISOString(), seq: 1, totals: { requests: 1, rerouted: 0, errors: 0 }, routes: [poolRoute] } });
      }
      if (url.pathname === "/api/groups") {
        return r.fulfill({ json: { models, pools: [pool], deciders: [], found: true, groups: [found] } });
      }
      return baseServe(r);
    });
    await page.goto("http://magpie.test/?view=routing");
    const chip = page.locator(".rt-hub i.rt-go[data-go='pool:codex']");
    await chip.waitFor({ state: "visible" });
    assert.equal(await page.locator("#view-routing").isVisible(), true);
    assert.equal(await page.locator("#view-groups").isVisible(), false);

    await chip.click();
    const poolRow = page.locator("#view-groups .rt-pool[data-provider='codex']");
    await poolRow.waitFor({ state: "visible" });
    assert.equal(await page.locator("#view-groups").isVisible(), true, "switches to Routing groups page");
    assert.equal(await page.locator("#view-routing").isVisible(), false, "hides Routing page");
    assert.equal(await poolRow.evaluate((el) => el.classList.contains("rt-found")), true, "highlights target pool row");
    assert.deepEqual(errors, []);
  });

  test(`${engine} en: jumping to a filtered-out group clears the filter and highlights the row`, async (t) => {
    const browser = await (engine === "webkit" ? webkit.launch() : chromium.launch({ channel: "chromium" }));
    const page = await (await browser.newContext({ viewport: { width: 1000, height: 620 }, reducedMotion: "reduce" })).newPage();
    t.after(() => browser.close());
    page.setDefaultTimeout(5000);
    page.setDefaultNavigationTimeout(60000);
    const errors = [];
    page.on("pageerror", (e) => errors.push(e.message));
    const g2 = { id: "other", name: "Other", members: ["b/m"], ready: true, memberInfo: info(["b/m"]) };
    const baseServe = serve("en", true);
    await page.route("**/*", async (r) => {
      const url = new URL(r.request().url());
      if (url.pathname === "/api/groups") return r.fulfill({ json: { models, pools: [], deciders: [], found: true, groups: [found, g2] } });
      return baseServe(r);
    });
    await page.goto("http://magpie.test/?view=groups");
    const filter = page.locator("#view-groups .rt-gfilter");
    await filter.waitFor({ state: "visible" });
    await filter.fill("Other");
    assert.equal(await page.locator("#view-groups .rt-group[data-id='auto-m']").count(), 0, "filtered out");

    await page.locator("#nav button[data-view='routing']").click();
    const go = page.locator("#view-routing .rt-go[data-go='group:auto-m']").first();
    await go.waitFor({ state: "visible" });
    await go.click();
    const row = page.locator("#view-groups .rt-group[data-id='auto-m']");
    await row.waitFor({ state: "visible" });
    assert.equal(await filter.inputValue(), "", "clears the active group filter");
    assert.equal(await row.evaluate((el) => el.classList.contains("rt-found")), true, "highlights target group row");
    assert.deepEqual(errors, []);
  });
}
