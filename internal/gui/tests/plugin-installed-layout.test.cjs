// Run with Node's test runner and Playwright on the module path; see README.md.
// Installed plugins layout: one list head ("Installed · N" + A→Z/Z→A) sits
// tightly over the installed card, any pending-update notice attaches flush to
// the top of that card (never leaving a double-stacked gap or losing itself on
// resort), active updates show a spinner at full opacity instead of a dimmed
// disabled pill, and a long Serves chip ellipsizes inside its row so the
// trailing kind chip (Provider) stays visible. Supports MAGPIE_PLUGINS_ASSETS
// for red-on-old verification and ARTIFACT_DIR for visual review.
const assert = require("node:assert/strict");
const fs = require("node:fs/promises");
const path = require("node:path");
const { test } = require("node:test");
const { chromium, webkit } = require("playwright");

const assets = process.env.MAGPIE_PLUGINS_ASSETS ? path.resolve(process.env.MAGPIE_PLUGINS_ASSETS) : path.resolve(__dirname, "../assets");

function makePlugins(withUpdates) {
  return [
    { spec: "@kurumiai/magpie-kurumiai", version: "0.5.2", providers: ["KurumiAI"] },
    { spec: "calc-tools", ownName: "Calc", version: "0.1.0", tools: ["calc_eval", "calc_convert", "calc_date"], providers: [] },
    { spec: "opencode-copilot-auth", version: "0.1.3", providers: ["GitHub Copilot"] },
    { spec: "lmem.agent.js", agent: { name: "lmem" }, isAgent: true, providers: [] },
    {
      spec: "@magpie-community/opencode-qoder-auth",
      ownName: "Qoder · 千问办公",
      version: withUpdates ? "0.2.94" : "0.2.95",
      latest: "0.2.95",
      serves: ["Qoder 国际版 (qoder.com)", "Qoder CN", "Qoder Teams", "QwenWork", "QwenWork 企业版"],
      providers: ["Qoder", "Qoder CN"],
    },
    {
      spec: "@magpie-community/opencode-workbuddy-auth",
      ownName: "WorkBuddy",
      version: withUpdates ? "0.2.65" : "0.2.68",
      latest: "0.2.68",
      serves: ["WorkBuddy (CodeBuddy)", "WorkBuddy 国际版 (WorkBuddy AI)"],
      providers: ["WorkBuddy AI", "WorkBuddy"],
    },
  ];
}

function server(lang, theme, state) {
  return async (route) => {
    const url = new URL(route.request().url());
    const json = (data) => route.fulfill({ json: data });
    if (url.pathname === "/boot.js") return route.fulfill({ contentType: "text/javascript", body: `window.bootPrefs = {lang:"${lang}",theme:"${theme}",web:false};` });
    if (url.pathname === "/wails/runtime.js") return route.fulfill({ contentType: "text/javascript", body: "export const Window = {};" });
    if (url.pathname === "/api/state") return json({ agents: [], profiles: [], settings: { lang, theme } });
    if (url.pathname === "/api/providers") return json({ providers: [], presets: [], excluded: [], gateway: { running: true, window: true }, plugins: [] });
    if (url.pathname === "/api/groups") return json({ groups: [], pools: [] });
    if (url.pathname === "/api/gateway/trace") return json({ routes: [] });
    if (url.pathname === "/api/plugins/updates") {
      const waiting = state.plugins.filter((e) => e.latest && e.version !== e.latest).map((e) => ({ spec: e.spec, package: e.spec, version: e.version, latest: e.latest }));
      return json({ checked: "2026-12-11T08:00:00Z", waiting, updated: [] });
    }
    if (url.pathname === "/api/plugins/market" || url.pathname === "/api/plugins" || url.pathname === "/api/plugins/listings") {
      const m = { listings: [], state: { bun: true, bunVersion: "1.4.5", plugins: state.plugins, picker: false } };
      return json(url.pathname === "/api/plugins" ? m.state : url.pathname === "/api/plugins/listings" ? { listings: m.listings } : m);
    }
    if (url.pathname === "/api/plugins/update") {
      if (state.holdUpdate) await state.holdUpdate;
      for (const p of state.plugins) if (p.latest) p.version = p.latest;
      return json({});
    }
    if (url.pathname.startsWith("/api/")) return json({});
    if (!/^\/[\w./-]*$/.test(url.pathname) || url.host !== "magpie.test") return route.fulfill({ status: 404, body: "" });
    const file = path.join(assets, url.pathname === "/" ? "index.html" : url.pathname);
    const contentType = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".svg": "image/svg+xml", ".png": "image/png" }[path.extname(file)];
    try { await route.fulfill({ body: await fs.readFile(file), contentType }); } catch { await route.fulfill({ status: 404, body: "" }); }
  };
}

const L = {
  en: { installed: "Installed", updating: "Updating…", provider: "Provider" },
  zh: { installed: "已安装", updating: "更新中…", provider: "供应商" },
  "zh-TW": { installed: "已安裝", updating: "更新中…", provider: "供應商" },
  ja: { installed: "インストール済み", updating: "アップデート中…", provider: "プロバイダー" },
  de: { installed: "Installiert", updating: "Wird aktualisiert…", provider: "Anbieter" },
};

const shot = async (page, name) => {
  if (!process.env.ARTIFACT_DIR) return;
  await fs.mkdir(process.env.ARTIFACT_DIR, { recursive: true });
  await page.screenshot({ path: path.join(process.env.ARTIFACT_DIR, name + ".png") });
};

for (const engine of (process.env.BROWSER ? [process.env.BROWSER] : ["chromium", "webkit"])) {
  test(engine + ": installed plugins card head, attached updates bar, busy state, and Serves truncation", async (t) => {
    const browser = await (engine === "webkit" ? webkit.launch() : chromium.launch({ channel: process.env.PLAYWRIGHT_CHANNEL || "chromium" }));
    t.after(() => browser.close());

    for (const [lang, width, theme] of [["zh", 1100, "light"], ["en", 1100, "dark"], ["zh", 560, "light"], ["zh-TW", 1100, "light"], ["ja", 1100, "light"], ["de", 1100, "light"]]) {
      await t.test(`${lang} ${width} ${theme}`, async () => {
        const w = L[lang];
        const ctx = await browser.newContext({ viewport: { width, height: 820 }, reducedMotion: "reduce" });
        const page = await ctx.newPage();
        page.setDefaultTimeout(5000);
        const errors = [];
        page.on("pageerror", (e) => errors.push(e.message));

        let releaseUpdate;
        const state = {
          plugins: makePlugins(true),
          holdUpdate: new Promise((resolve) => { releaseUpdate = resolve; }),
        };
        await page.route("**/*", server(lang, theme, state));

        await page.goto("http://magpie.test/?view=plugins");
        const view = page.locator("#view-plugins");
        await view.waitFor({ state: "visible" });
        await page.locator(":is(#view-plugins .lib-tabs .opt, .nav-s):visible").nth(2).click();
        await view.locator(".pm-row").first().waitFor();
        const settle = () => page.evaluate(() => Promise.all(document.querySelectorAll("#view-plugins .pm-body").values ? [...document.querySelectorAll("#view-plugins .pm-body")].flatMap((e) => e.getAnimations().map((a) => a.finished.catch(() => {}))) : []));
        await settle();

        // 1. List head sits above the card with the left count anchor and right sort control
        const head = view.locator(".pm-listhead");
        const card = view.locator(".list.pm-installed");
        const bar = view.locator(".pm-updates");
        await head.waitFor();
        await card.waitFor();
        await bar.waitFor();

        assert.equal((await head.locator(".label").textContent()).trim(), `${w.installed} · 6`);
        const geom = await page.evaluate(() => {
          const h = document.querySelector("#view-plugins .pm-listhead");
          const c = document.querySelector("#view-plugins .list.pm-installed");
          const b = document.querySelector("#view-plugins .pm-updates");
          const firstRow = document.querySelector("#view-plugins .pm-list .pm-row");
          const hr = h.getBoundingClientRect();
          const cr = c.getBoundingClientRect();
          const br = b.getBoundingClientRect();
          const rr = firstRow.getBoundingClientRect();
          return {
            headToCard: Math.round(cr.top - hr.bottom),
            barInCard: b.parentElement === c,
            barTopFlush: Math.abs(br.top - (cr.top + 1)) <= 1.5,
            barLeftFlush: Math.abs(br.left - (cr.left + 1)) <= 1.5,
            barRightFlush: Math.abs(br.right - (cr.right - 1)) <= 1.5,
            barToRow: Math.round(rr.top - br.bottom),
            barBorderBottom: getComputedStyle(b).borderBottomWidth,
            barBeforeList: !!(b.compareDocumentPosition(c.querySelector(".pm-list")) & Node.DOCUMENT_POSITION_FOLLOWING),
          };
        });
        assert.ok(geom.headToCard >= 4 && geom.headToCard <= 12, `head-to-card gap should be tight, got ${geom.headToCard}px`);
        assert.equal(geom.barInCard, true, ".pm-updates attaches inside .list.pm-installed");
        assert.equal(geom.barTopFlush, true, ".pm-updates sits flush at top of card");
        assert.equal(geom.barLeftFlush && geom.barRightFlush, true, ".pm-updates matches card inner width");
        assert.ok(Math.abs(geom.barToRow) <= 1, `no gap between .pm-updates and first row, got ${geom.barToRow}px`);
        assert.equal(geom.barBorderBottom, "1px", ".pm-updates separates from rows with a 1px hairline");
        assert.equal(geom.barBeforeList, true, ".pm-updates precedes .pm-list");

        if (lang === "zh" && width === 1100 && theme === "light") await shot(page, `installed-outdated-${engine}`);
        if (lang === "zh" && width === 560 && theme === "light") await shot(page, `installed-narrow-${engine}`);
        if (lang === "en" && width === 1100 && theme === "dark") await shot(page, `installed-dark-${engine}`);

        // 2. Resorting keeps .pm-updates intact and does not jump the page
        const headTop = () => page.evaluate(() => document.querySelector("#view-plugins .pm-listhead").getBoundingClientRect().top);
        const headTopBefore = await headTop();
        await page.locator('.segs.sortby[data-sort="plugins"] .opt').nth(1).click();
        assert.equal(await bar.count(), 1, "resorting keeps the attached update bar");
        const firstAfterZa = await view.locator(".pm-list .pm-row .name > span:first-child").first().textContent();
        assert.equal(firstAfterZa, "WorkBuddy");
        await page.locator('.segs.sortby[data-sort="plugins"] .opt').nth(0).click();
        const headTopAfter = await headTop();
        assert.equal(headTopAfter, headTopBefore, "resorting does not shift the list head");

        // 3. Long Serves chip truncates cleanly with ellipsis without clipping plugin title or trailing Provider chip
        const qoder = view.locator(".pm-row", { hasText: "Qoder · 千问办公" });
        const chipCheck = await qoder.evaluate((row) => {
          const nm = row.querySelector(".name");
          const title = nm.querySelector(":scope > span:first-child");
          const moved = row.querySelector(".pm-chip.moved");
          const txt = moved?.querySelector("span:last-child");
          const kind = row.querySelector(".pm-chip.kind.pv");
          const nr = nm.getBoundingClientRect();
          const tr = title.getBoundingClientRect();
          const mr = moved.getBoundingClientRect();
          const kr = kind.getBoundingClientRect();
          const ts = getComputedStyle(txt);
          return {
            titleIntact: title.scrollWidth <= title.clientWidth + 0.5 && tr.right <= nr.right + 0.5,
            movedFits: mr.right <= nr.right + 0.5 && mr.left >= nr.left - 0.5,
            kindVisible: kr.width > 10 && kr.right <= nr.right + 0.5 && kr.left >= mr.right - 0.5,
            ellipsis: ts.textOverflow === "ellipsis" && ts.overflow === "hidden",
          };
        });
        assert.equal(chipCheck.titleIntact, true, "plugin title stays intact while Serves chip shrinks");
        assert.equal(chipCheck.movedFits, true, "Serves chip stays inside .name");
        assert.equal(chipCheck.kindVisible, true, `${w.provider} chip stays visible after truncated Serves chip`);
        assert.equal(chipCheck.ellipsis, true, "Serves chip text uses ellipsis");

        // 4. Active update shows spinner + crisp busy state (no washed-out 0.55 opacity)
        const allBtn = bar.locator("button.pm-act.pm-up");
        await allBtn.click();
        await bar.locator("button.pm-act.pm-up.busy").waitFor();
        const busyInfo = await page.evaluate(() => {
          const b = document.querySelector("#view-plugins .pm-updates button.pm-act.pm-up.busy");
          const rowBtn = document.querySelector("#view-plugins .pm-list .pm-row button.pm-act.pm-up.busy");
          return {
            allText: b?.textContent?.trim(),
            allSpin: !!b?.querySelector(".spin"),
            allOpacity: b ? getComputedStyle(b).opacity : null,
            rowText: rowBtn?.textContent?.trim(),
            rowSpin: !!rowBtn?.querySelector(".spin"),
            rowOpacity: rowBtn ? getComputedStyle(rowBtn).opacity : null,
          };
        });
        assert.equal(busyInfo.allText, w.updating);
        assert.equal(busyInfo.allSpin, true, "Update all shows spinner while updating");
        assert.equal(busyInfo.allOpacity, "1", "Update all stays at full opacity while updating");
        assert.equal(busyInfo.rowText, w.updating);
        assert.equal(busyInfo.rowSpin, true, "Outdated row button shows spinner while Update all runs");
        assert.equal(busyInfo.rowOpacity, "1", "Row button stays at full opacity while updating");

        if (lang === "zh" && width === 1100 && theme === "light") await shot(page, `installed-updating-${engine}`);

        // Release update and verify bar disappears without shifting the list head
        releaseUpdate();
        await page.waitForFunction(() => !document.querySelector("#view-plugins .pm-updates") && !!document.querySelector("#view-plugins .pm-listhead") && document.querySelector("#view-plugins .pm-listhead").getBoundingClientRect().height > 0);
        await settle();
        const headTopClean = await headTop();
        assert.equal(headTopClean, headTopBefore, "removing the update bar keeps the list head stationary");
        if (lang === "zh" && width === 1100 && theme === "light") await shot(page, `installed-clean-${engine}`);

        assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true, "no sideways scroll");
        assert.deepEqual(errors, []);
        await ctx.close();
      });
    }

    // Single-plugin case: left count label still renders without a redundant sort control
    await t.test("single plugin shows count without sort control", async () => {
      const ctx = await browser.newContext({ viewport: { width: 980, height: 760 }, reducedMotion: "reduce" });
      const page = await ctx.newPage();
      page.setDefaultTimeout(5000);
      const state = { plugins: [makePlugins(false)[0]] };
      await page.route("**/*", server("zh", "light", state));
      await page.goto("http://magpie.test/?view=plugins");
      await page.locator(":is(#view-plugins .lib-tabs .opt, .nav-s):visible").nth(2).click();
      await page.locator("#view-plugins .pm-row").first().waitFor();
      assert.equal((await page.locator("#view-plugins .pm-listhead .label").textContent()).trim(), "已安装 · 1");
      assert.equal(await page.locator('#view-plugins .segs.sortby[data-sort="plugins"]').count(), 0);
      await ctx.close();
    });
  });
}
