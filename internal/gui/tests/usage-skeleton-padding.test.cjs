// Run with Node's test runner and Playwright on the module path; see README.md.
// Regression check: Usage Overview preload skeletons in wide mode must keep
// card padding so pulsing .skeleton bars stay cleanly inset from card borders
// (never zeroed by .wide-full { padding: 0 }).
const assert = require("node:assert/strict");
const fs = require("node:fs/promises");
const path = require("node:path");
const { test } = require("node:test");
const { chromium, webkit } = require("playwright");

const assets = path.resolve(__dirname, "../assets");

function serve(st) {
  const settings = { theme: "dark", lang: "zh", quotaLeft: true, currency: "usd", quotaWide: true };
  return async (route) => {
    const url = new URL(route.request().url());
    const json = (body) => route.fulfill({ json: body });
    if (url.pathname === "/boot.js") return route.fulfill({ contentType: "text/javascript", body: 'window.bootPrefs = {lang:"zh",theme:"dark",web:false};' });
    if (url.pathname === "/wails/runtime.js") return route.fulfill({ contentType: "text/javascript", body: "export const Window = {};" });
    if (url.pathname === "/api/state") return json({ agents: [], profiles: [], settings });
    if (url.pathname === "/api/settings") return json(settings);
    if (url.pathname === "/api/usage") { await st.usageGate; return json({ calls: 0, errors: 0, input: 0, output: 0, cost: 0, series: [], agents: [], models: [] }); }
    if (url.pathname === "/api/usage/quotas") { await st.quotaGate; return json([]); }
    if (url.pathname === "/api/usage/quotas/history") return json([]);
    if (url.pathname === "/api/window/fit") return route.fulfill({ status: 204 });
    if (url.pathname.startsWith("/api/")) return json({});
    const file = path.join(assets, url.pathname === "/" ? "index.html" : url.pathname);
    const contentType = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".svg": "image/svg+xml", ".png": "image/png" }[path.extname(file)];
    try { await route.fulfill({ body: await fs.readFile(file), contentType }); } catch { await route.fulfill({ status: 404 }); }
  };
}

for (const engine of (process.env.BROWSER ? [process.env.BROWSER] : ["chromium", "webkit"])) {
test(`${engine}: Usage Overview wide-mode skeleton cards keep border padding and inset bars`, async (t) => {
  const browser = await (engine === "webkit" ? webkit.launch() : chromium.launch({ channel: "chromium" }));
  t.after(() => browser.close());
  const page = await (await browser.newContext({ viewport: { width: 1180, height: 720 }, reducedMotion: "no-preference" })).newPage();
  page.setDefaultTimeout(8000);
  const errors = [];
  page.on("pageerror", (e) => errors.push(e.message));

  let releaseUsage, releaseQuotas;
  const st = {
    usageGate: new Promise((r) => { releaseUsage = r; }),
    quotaGate: new Promise((r) => { releaseQuotas = r; }),
  };
  await page.addInitScript(() => { localStorage.setItem("magpie.quotaLayout", "wide"); });
  await page.route("**/*", serve(st));
  await page.goto("http://magpie.test/?view=usage");
  await page.locator("#subscriptionUsage .subscription-card.skeleton-card").nth(1).waitFor();
  await page.locator("#usageOvStrip .usage-ov-tile.loading-ov").nth(3).waitFor();
  await page.waitForTimeout(150);

  const report = await page.evaluate(() => {
    const list = document.querySelector("#subscriptionUsage");
    const listRect = list.getBoundingClientRect();
    const skCards = [...list.querySelectorAll(":scope > .subscription-card.skeleton-card")].map((card) => {
      const cs = getComputedStyle(card);
      const r = card.getBoundingClientRect();
      const bars = [...card.querySelectorAll(".skeleton")].map((b) => {
        const br = b.getBoundingClientRect();
        return {
          cls: b.className,
          insetLeft: br.left - r.left,
          insetRight: r.right - br.right,
          insetTop: br.top - r.top,
          insetBottom: r.bottom - br.bottom,
        };
      });
      return {
        wideFull: card.classList.contains("wide-full"),
        wideSoloFull: card.classList.contains("wide-solo-full"),
        widthRatio: listRect.width > 0 ? r.width / listRect.width : 0,
        padTop: parseFloat(cs.paddingTop),
        padRight: parseFloat(cs.paddingRight),
        padBottom: parseFloat(cs.paddingBottom),
        padLeft: parseFloat(cs.paddingLeft),
        borderLeft: parseFloat(cs.borderLeftWidth),
        bars,
      };
    });
    const ovTiles = [...document.querySelectorAll("#usageOvStrip .usage-ov-tile.loading-ov")].map((tile) => {
      const cs = getComputedStyle(tile);
      const r = tile.getBoundingClientRect();
      const bars = [...tile.querySelectorAll(".skeleton")].map((b) => {
        const br = b.getBoundingClientRect();
        return { insetLeft: br.left - r.left, insetRight: r.right - br.right };
      });
      return {
        padLeft: parseFloat(cs.paddingLeft),
        padRight: parseFloat(cs.paddingRight),
        borderLeft: parseFloat(cs.borderLeftWidth),
        bars,
      };
    });
    return { isWide: list.classList.contains("wide"), skCards, ovTiles };
  });

  releaseUsage();
  releaseQuotas();

  assert.equal(errors.length, 0, `unexpected page errors: ${errors.join("; ")}`);
  assert.equal(report.isWide, true, "expected #subscriptionUsage to be in wide mode");
  assert.equal(report.skCards.length, 2);
  for (const [i, card] of report.skCards.entries()) {
    assert.equal(card.wideFull, false, `skeleton card ${i} must not receive .wide-full (padding: 0)`);
    assert.ok(card.widthRatio > 0.95, `skeleton card ${i} should span full row width, got ratio ${card.widthRatio}`);
    assert.ok(card.borderLeft >= 1, `skeleton card ${i} should keep visible border`);
    assert.ok(card.padLeft >= 12 && card.padRight >= 12, `skeleton card ${i} lost horizontal padding: L=${card.padLeft} R=${card.padRight}`);
    assert.ok(card.padTop >= 10 && card.padBottom >= 10, `skeleton card ${i} lost vertical padding: T=${card.padTop} B=${card.padBottom}`);
    assert.ok(card.bars.length >= 3, `skeleton card ${i} should render 3 skeleton bars`);
    for (const bar of card.bars) {
      assert.ok(bar.insetLeft >= 12, `skeleton bar ${bar.cls} flush against left edge: insetLeft=${bar.insetLeft}`);
      assert.ok(bar.insetRight >= 12, `skeleton bar ${bar.cls} flush against right edge: insetRight=${bar.insetRight}`);
      assert.ok(bar.insetTop >= 8 && bar.insetBottom >= 8, `skeleton bar ${bar.cls} flush against vertical edge: T=${bar.insetTop} B=${bar.insetBottom}`);
    }
  }
  assert.equal(report.ovTiles.length, 4);
  for (const [i, tile] of report.ovTiles.entries()) {
    assert.ok(tile.borderLeft >= 1 && tile.padLeft >= 10 && tile.padRight >= 10, `ov tile ${i} missing border/padding`);
    for (const bar of tile.bars) {
      assert.ok(bar.insetLeft >= 10 && bar.insetRight >= 10, `ov tile ${i} bar flush with edge`);
    }
  }
});
}
