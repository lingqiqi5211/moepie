// Run with Node's test runner and Playwright on the module path; see README.md.
// What the routing groups saved, turned off (chen on Discord, 12-04, who
// runs the web GUI): a faint × at a small card's top right, there while
// the pointer is over the card or focus is in it (always on a touch
// screen; the sidebar card's sits on its corner, chen 12-05), hides the
// small cards, the sidebar's and the tray line, and leaves the Routing
// groups page's panel (chen, 12-05). It saves noSavingsCard (a setting,
// so it goes with Sync and outlives a reinstall), and the status line
// says Settings › General brings it back. Settings › General's Routing
// savings (noSavings), On by default, hides all three when Off, and On
// brings back all three, a card closed by its × too. A noSavings an older
// × saved keeps all three away until then. The page's panel has its own
// Hide, a text button before its fold (chen, 12-06): it hides that panel
// alone (noSavingsPanel), the small cards kept, the status line says
// where it comes back, and On in Settings brings it back too. Only while
// the panel is open: it goes and comes back as the periods and Share do
// when the panel folds (chen, 12-06). Every language, Chromium and WebKit.
const assert = require("node:assert/strict");
const fs = require("node:fs/promises");
const path = require("node:path");
const { test } = require("node:test");
const { chromium, webkit } = require("playwright");

const assets = path.resolve(process.env.MAGPIE_ROUTING_ASSETS || path.join(__dirname, "../assets"));
const models = [
  { id: "a/cheap", name: "cheap", providerName: "A", icon: "generic" },
  { id: "b/dear", name: "dear", providerName: "B", icon: "generic" },
];
const info = (ids) => ids.map((id) => ({ id, ready: true, provider: id.split("/")[0], name: id.split("/")[0].toUpperCase() }));
const groups = [{ id: "mix", name: "Mix", members: ["a/cheap", "b/dear"], ready: true, memberInfo: info(["a/cheap", "b/dear"]) }];
const dayOf = (back) => {
  const d = new Date();
  d.setDate(d.getDate() - back);
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;
};
const saved = (p) => {
  const days = Array.from({ length: 30 }, (_, i) => ({ day: dayOf(29 - i), cost: 0.4, alone: 2 }));
  return { period: p || "30d", cost: 12, alone: 60, calls: 40, unpriced: 0, groups: [{ id: "mix", name: "Mix", cost: 12, alone: 60, member: "b/dear", calls: 40, daily: days.map((d) => [d.cost, d.alone]) }], days };
};

const words = {
  en: { label: "Routing savings", note: "Card hidden; Routing savings in Settings › General brings it back", hide: "Hide", panel: "Panel hidden; Routing savings in Settings › General brings it back" },
  zh: { label: "智能路由已省", note: "已隐藏这张卡片，在 设置 › 常规 › 智能路由已省 选 开启 即可恢复", hide: "隐藏", panel: "已隐藏这个面板，在 设置 › 常规 › 智能路由已省 选 开启 即可恢复" },
  "zh-TW": { label: "智慧路由已省", note: "已隱藏這張卡片，在 設定 › 常規 › 智慧路由已省 選 開啟 即可恢復", hide: "隱藏", panel: "已隱藏這個面板，在 設定 › 常規 › 智慧路由已省 選 開啟 即可恢復" },
  ja: { label: "ルーティングで節約", note: "カードを隠しました。設定 › 一般 › ルーティングで節約 を オン にすると戻ります", hide: "非表示", panel: "パネルを隠しました。設定 › 一般 › ルーティングで節約 を オン にすると戻ります" },
  de: { label: "Durch Routing gespart", note: "Karte ausgeblendet; „An“ bei Einstellungen › Allgemein › Durch Routing gespart holt sie zurück", hide: "Ausblenden", panel: "Bereich ausgeblendet; „An“ bei Einstellungen › Allgemein › Durch Routing gespart holt ihn zurück" },
};

// st: the saved settings, as the server keeps them (api.go's
// settings/savings and settingsapi.Merge); log: what was posted
function serve(lang, web, st, log) {
  const settings = () => ({ lang, theme: "light", searchVendors: [], searchAPIs: [], ...st });
  return async (r) => {
    const url = new URL(r.request().url());
    const json = (data) => r.fulfill({ json: data });
    const posted = () => JSON.parse(r.request().postData() || "{}");
    if (url.pathname === "/boot.js") return r.fulfill({ contentType: "text/javascript", body: `window.bootPrefs = ${JSON.stringify({ lang, theme: "light", web, ...(st.noSavings ? { noSavings: true } : {}), ...(st.noSavingsCard ? { noSavingsCard: true } : {}), ...(st.noSavingsPanel ? { noSavingsPanel: true } : {}) })};` });
    if (url.pathname === "/wails/runtime.js") return r.fulfill({ contentType: "text/javascript", body: "export const Window = {};" });
    // log.slow holds the window's first read of the settings, so what is
    // drawn before it comes from boot.js alone
    if (url.pathname === "/api/state" && log.slow) await new Promise((ok) => setTimeout(ok, log.slow));
    if (url.pathname === "/api/state" && !url.search) log.push(["state"]);
    if (url.pathname === "/api/state") return json({ agents: [{ id: "claude", name: "Claude Code", path: "/test/claude", fields: [] }], profiles: [], settings: settings() });
    if (url.pathname === "/api/settings") {
      if (r.request().method() === "POST") {
        const b = posted();
        log.push(["settings", b]);
        Object.assign(st, b);
        if (b.noSavings === false) st.noSavingsCard = st.noSavingsPanel = st.noGroupSavings = false;
      }
      return json(settings());
    }
    if (url.pathname === "/api/settings/savings") {
      const b = posted();
      log.push(["savings", b]);
      if ("on" in b) {
        st.noSavings = !b.on;
        if (b.on) st.noSavingsCard = st.noSavingsPanel = st.noGroupSavings = false;
      }
      if ("card" in b) st.noSavingsCard = !b.card;
      if ("panel" in b) st.noSavingsPanel = !b.panel;
      return json(settings());
    }
    if (url.pathname === "/api/plugins") return json({ plugins: [] });
    if (url.pathname === "/api/gateway/trace") {
      if (url.searchParams.get("wait")) return new Promise(() => {});
      return json({ mine: true, now: new Date().toISOString(), seq: 0, totals: { requests: 0, rerouted: 0, errors: 0 }, routes: [] });
    }
    if (url.pathname === "/api/gateway/history") return json({ cut: false, days: [], routes: [] });
    if (url.pathname === "/api/groups") return json({ models, pools: [], deciders: [], found: true, groups, templates: [] });
    if (url.pathname === "/api/groups/saved") {
      log.push(["saved"]);
      return json(saved(url.searchParams.get("period")));
    }
    if (url.pathname === "/api/window/main") {
      log.push(["window"]);
      return json({});
    }
    if (url.pathname === "/api/window/fit") return r.fulfill({ status: 204 });
    if (url.pathname === "/api/usage/quotas") return json([]);
    if (url.pathname === "/api/providers") return json({ providers: [], presets: [], excluded: [], gateway: { running: true, window: true, url: "http://127.0.0.1:3999" } });
    if (url.pathname.startsWith("/api/")) return json({});
    const file = path.join(assets, url.pathname === "/" ? "index.html" : url.pathname);
    const contentType = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".svg": "image/svg+xml", ".png": "image/png" }[path.extname(file)];
    await r.fulfill({ body: await fs.readFile(file), contentType });
  };
}

// the page's boot under the whole suite's load (#3478)
const boot = 15000;

async function open(t, engine, { lang = "en", width = 1280, web = false, st = {}, at = "/?view=groups", touch = false, motion = "reduce" } = {}) {
  const browser = await (engine === "webkit" ? webkit.launch() : chromium.launch({ channel: "chromium" }));
  t.after(() => browser.close());
  const ctx = await browser.newContext({ viewport: { width, height: 900 }, reducedMotion: motion, ...(touch ? { hasTouch: true, isMobile: true } : {}) });
  const page = await ctx.newPage();
  page.setDefaultTimeout(5000);
  page.setDefaultNavigationTimeout(60000);
  const errors = [], log = [];
  page.on("pageerror", (e) => errors.push(e.message));
  await page.route("**/*", serve(lang, web, st, log));
  await page.goto("http://magpie.test" + at);
  return { page, errors, log };
}

// the × as it looks: shown, and whether a click can reach it
const look = (x) => x.evaluate((b) => ({ opacity: +getComputedStyle(b).opacity, reach: getComputedStyle(b).pointerEvents !== "none" }));
// shown: the box takes room on the page
const shown = (page, q) => page.evaluate((q) => [...document.querySelectorAll(q)].some((e) => e.getClientRects().length > 0), q);
// the pointer well off every card
const away = (page) => page.mouse.move(700, 880);

for (const engine of (process.env.BROWSER ? [process.env.BROWSER] : ["chromium", "webkit"])) {
  for (const [lang, w] of Object.entries(words)) {
    test(`${engine} ${lang}: the page's panel's Hide, before its fold, hides the panel, and Settings › General brings it back`, async (t) => {
      const st = {};
      const { page, errors, log } = await open(t, engine, { lang, st });
      const hero = page.locator("#view-groups .sv-hero"), hide = hero.locator(".sv-top > .sv-hide");
      await hero.locator(".sv-big").waitFor({ timeout: boot });
      assert.equal(await shown(page, "#side .sv-sidebox"), false, "no sidebar card");
      // a text button, in the row's order: the periods, Share, Hide, the fold
      assert.equal(await hide.textContent(), w.hide);
      assert.deepEqual(await hero.locator(".sv-top").evaluate((r) => [...r.children].map((n) => n.matches(".sv-pers") ? "periods" : n.matches(".sv-share") ? "share" : n.matches(".sv-hide") ? "hide" : n.matches(".sv-fold") ? "fold" : "").filter(Boolean)), ["periods", "share", "hide", "fold"]);
      const [pb, sb, hb, fb] = await Promise.all([".sv-pers", ".sv-share", ".sv-hide", ".sv-fold"].map((q) => hero.locator(".sv-top > " + q).boundingBox()));
      assert(pb.x + pb.width <= sb.x + 0.5 && sb.x + sb.width <= hb.x + 0.5 && hb.x + hb.width <= fb.x + 0.5, `side by side, none over another: ${JSON.stringify({ pb, sb, hb, fb })}`);
      assert(Math.abs(hb.y + hb.height / 2 - (fb.y + fb.height / 2)) <= 1.5, `on the chevron's line: ${JSON.stringify({ hb, fb })}`);
      // folded, there is no Hide: the row is the sum and the chevron
      await hero.locator(".sv-fold").click();
      await page.waitForFunction(() => document.querySelector("#view-groups .sv-hero").classList.contains("folded"));
      assert.equal(await hero.locator(".sv-hide").count(), 0, "no Hide while folded");
      assert.equal(await hero.locator(".sv-top").evaluate((r) => r.lastElementChild.className), "icon sv-fold");
      assert.equal(log.filter(([k]) => k === "savings").length, 0, "folding hides nothing");
      await hero.locator(".sv-fold").click();
      await page.waitForFunction(() => !document.querySelector("#view-groups .sv-hero").classList.contains("folded"));
      await hero.locator(".sv-big").waitFor();

      const before = log.filter(([k]) => k === "settings").length;
      await hide.click();
      await page.waitForFunction(() => document.documentElement.dataset.savingsPanel === "off");
      assert.deepEqual(log.filter(([k]) => k === "savings").map(([, b]) => b), [{ panel: false }]);
      assert.equal(log.filter(([k]) => k === "settings").length, before, "saved by its own route, once");
      assert.equal(await page.locator("#status").textContent(), w.panel);
      assert.equal(await shown(page, ".modal"), false, "no sheet asks");
      assert.equal(await shown(page, "#view-groups .sv-hero"), false, "the panel gone");
      assert.equal(await page.evaluate(() => document.documentElement.dataset.savings), undefined);

      // a reload with this browser's storage emptied: gone from the first
      // paint, as the server's settings say, before the window reads them
      await page.evaluate(() => { localStorage.clear(); sessionStorage.clear(); });
      log.slow = 2500;
      await page.addInitScript(() => {
        window.__heroSeen = false;
        new MutationObserver(() => { const h = document.querySelector("#view-groups .sv-hero"); if (h && h.getClientRects().length) window.__heroSeen = true; }).observe(document, { subtree: true, childList: true, attributes: true });
      });
      await page.reload();
      await page.locator('#view-groups .rt-group[data-id="mix"]').waitFor({ timeout: boot });
      await page.waitForTimeout(3000); // the first read's moment (saved.js waits 800ms), and the settings'
      log.slow = 0;
      assert.equal(await page.evaluate(() => document.documentElement.dataset.savingsPanel), "off");
      assert.equal(await page.evaluate(() => window.__heroSeen), false, "the panel never drawn after a reload");

      // Settings › General's On brings it back
      await page.evaluate(() => window.show("settings"));
      const row = page.locator("#savingsRow");
      await row.locator(".segs").waitFor({ timeout: boot });
      assert.equal(await row.locator(".name").textContent(), w.label);
      await row.locator(".opt").nth(1).click();
      await page.waitForFunction(() => !document.documentElement.dataset.savingsPanel);
      assert.equal(st.noSavingsPanel, false);
      await page.evaluate(() => window.show("groups"));
      await hero.locator(".sv-hide").waitFor({ timeout: boot });
      assert.deepEqual(errors, []);
    });
  }

  // Hide only on the open panel, gone and back with the periods and Share
  // as it folds and opens: the same fade, the same time, the same curve
  // (chen, 12-06). Every call to animate() is recorded in the page, so a
  // busy machine can't miss one.
  const spy = () => {
    window.__anims = [];
    const animate = Element.prototype.animate;
    Element.prototype.animate = function (kf, opt) {
      const ghost = this.classList.contains("sv-ghost");
      const seen = (q) => { const n = this.querySelector(q); return n ? getComputedStyle(n).visibility !== "hidden" : null; };
      window.__anims.push({ n: this.matches(".sv-hide") ? "hide" : this.matches(".sv-share") ? "share" : ghost ? "ghost" : "", kf: JSON.stringify(kf), opt: JSON.stringify(opt), hide: ghost ? seen(".sv-hide") : null, share: ghost ? seen(".sv-share") : null });
      return animate.call(this, kf, opt);
    };
  };
  for (const [lang, width] of [1280, 390].flatMap((w) => Object.keys(words).map((l) => [l, w]))) {
    test(`${engine} ${lang} ${width}px: the panel's Hide shows only while it is open, and goes and comes as Share does`, async (t) => {
      const { page, errors, log } = await open(t, engine, { lang, width, web: width < 760, motion: "no-preference" });
      const hero = page.locator("#view-groups .sv-hero");
      await hero.locator(".sv-big").waitFor({ timeout: boot });
      await hero.locator(".sv-top > .sv-share").waitFor();
      await page.evaluate(spy);
      const said = (n) => page.evaluate((n) => window.__anims.filter((a) => a.n === n), n);

      // folding: Hide fades in the row that was, beside Share, as it goes
      await hero.locator(".sv-fold").click();
      await page.waitForFunction(() => document.querySelector("#view-groups .sv-hero").classList.contains("folded"));
      const ghost = await said("ghost");
      assert.equal(ghost.length, 1, "the open row fades once");
      assert.deepEqual([ghost[0].hide, ghost[0].share], [true, true], "Hide fades with Share");
      assert.deepEqual(JSON.parse(ghost[0].kf), [{ opacity: 1 }, { opacity: 0 }]);
      assert.equal(JSON.parse(ghost[0].opt).easing, "cubic-bezier(.23, 1, .32, 1)");
      assert.ok(JSON.parse(ghost[0].opt).duration < 300, ghost[0].opt);
      await page.waitForFunction(() => !document.querySelector("#view-groups .sv-hero > .sv-ghost"));
      assert.equal(await hero.locator(".sv-hide").count(), 0, "no Hide while folded");
      assert.equal(await hero.locator(".sv-top").evaluate((r) => r.lastElementChild.className), "icon sv-fold");

      // opening: Hide fades in as Share does
      await page.evaluate(() => { window.__anims = []; });
      await hero.locator(".sv-fold").click();
      await hero.locator(".sv-top > .sv-hide").waitFor();
      const [hide, share] = [await said("hide"), await said("share")];
      assert.equal(hide.length, 1, "Hide fades in once");
      assert.deepEqual(hide.map(({ kf, opt }) => [kf, opt]), share.map(({ kf, opt }) => [kf, opt]), "the same as Share");
      const opt = JSON.parse(hide[0].opt);
      assert.deepEqual(JSON.parse(hide[0].kf), [{ opacity: 0 }, { opacity: 1 }]);
      assert.equal(opt.easing, "cubic-bezier(.23, 1, .32, 1)");
      assert.ok(opt.duration + opt.delay < 300, `under 300ms: ${hide[0].opt}`);
      assert.equal(await hero.locator(".sv-top").evaluate((r) => [...r.children].slice(-2).map((n) => n.className).join()), "text sv-hide,icon sv-fold");
      assert.equal(log.filter(([k]) => k === "savings").length, 0, "folding hides nothing");
      assert.deepEqual(errors, []);
    });
  }

  // with motion reduced: Hide still fades in as Share does, and nothing
  // moves
  test(`${engine}: with motion reduced the panel's Hide only fades, as Share`, async (t) => {
    const { page, errors } = await open(t, engine, { width: 390, web: true });
    const hero = page.locator("#view-groups .sv-hero");
    await hero.locator(".sv-big").waitFor({ timeout: boot });
    await hero.locator(".sv-top > .sv-share").waitFor();
    await page.evaluate(spy);
    await hero.locator(".sv-fold").click();
    await page.waitForFunction(() => document.querySelector("#view-groups .sv-hero").classList.contains("folded"));
    assert.equal(await hero.locator(".sv-hide").count(), 0, "no Hide while folded");
    await hero.locator(".sv-fold").click();
    await hero.locator(".sv-top > .sv-hide").waitFor();
    const all = await page.evaluate(() => window.__anims);
    const of = (n) => all.filter((a) => a.n === n).map(({ kf, opt }) => [kf, opt]);
    assert.equal(of("hide").length, 1);
    assert.deepEqual(of("hide"), of("share"));
    assert.deepEqual(JSON.parse(of("hide")[0][0]), [{ opacity: 0 }, { opacity: 1 }]);
    assert.deepEqual(all.filter((a) => /transform|translate|scale/.test(a.kf)), [], "nothing moves");
    assert.deepEqual(errors, []);
  });

  // a phone's width: the row wraps, Hide still before the fold and whole
  test(`${engine}: at a phone's width Hide sits before the fold, inside the panel`, async (t) => {
    const { page, errors } = await open(t, engine, { width: 390, web: true });
    const hero = page.locator("#view-groups .sv-hero");
    await hero.locator(".sv-big").waitFor({ timeout: boot });
    const [cb, hb, fb] = await Promise.all([hero.boundingBox(), hero.locator(".sv-hide").boundingBox(), hero.locator(".sv-fold").boundingBox()]);
    assert(hb.x >= cb.x && hb.x + hb.width <= fb.x + 0.5 && fb.x + fb.width <= cb.x + cb.width, `inside, before the fold: ${JSON.stringify({ cb, hb, fb })}`);
    assert(Math.abs(hb.y + hb.height / 2 - (fb.y + fb.height / 2)) <= 1.5, `on the chevron's line: ${JSON.stringify({ hb, fb })}`);
    assert.deepEqual(errors, []);
  });

  test(`${engine}: Off in Settings hides the page's panel, On brings it back`, async (t) => {
    const st = {};
    const { page, errors, log } = await open(t, engine, { at: "/?view=settings&tab=general", st });
    const row = page.locator("#savingsRow");
    await row.locator(".segs").waitFor({ timeout: boot });
    assert.match(await row.locator(".opt").nth(1).getAttribute("class"), /\bon\b/, "On by default");
    await row.locator(".opt").nth(0).click();
    await page.waitForFunction(() => document.documentElement.dataset.savings === "off");
    assert.equal(log.filter(([k]) => k === "settings").at(-1)[1].noSavings, true);
    await page.evaluate(() => window.show("groups"));
    await page.locator('#view-groups .rt-group[data-id="mix"]').waitFor();
    assert.equal(await shown(page, "#view-groups .sv-hero"), false);
    assert.equal(await shown(page, "#side .sv-sidebox"), false);
    await page.evaluate(() => window.show("settings"));
    await row.locator(".opt").nth(1).click();
    await page.waitForFunction(() => !document.documentElement.dataset.savings);
    await page.evaluate(() => window.show("groups"));
    await page.locator("#view-groups .sv-hero .sv-fold").waitFor({ timeout: boot });
    assert.equal(await shown(page, "#side .sv-sidebox"), false, "sidebar card stays absent");
    assert.deepEqual(errors, []);
  });
}
