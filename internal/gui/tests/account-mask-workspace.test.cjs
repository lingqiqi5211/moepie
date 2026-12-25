// Run with Node's test runner and Playwright on the module path; see README.md.
// Hide accounts hides the workspace a Codex account is told apart by too: one
// email in two Team workspaces is saved as "email · Team" and "email · Team ·
// 1a2b3c4d" (provider.codexName), and Usage draws what follows the email as a
// badge of its own (splitUserNode). Clicking the eye on one account shows only
// that exact account — never leaking a shared workspace suffix onto another
// account in the same workspace or a shared email onto another workspace,
// including after switching views (e.g. Usage -> Providers -> Usage).
const assert = require("node:assert/strict");
const fs = require("node:fs/promises");
const path = require("node:path");
const { test } = require("node:test");
const { chromium, webkit } = require("playwright");

const assets = path.resolve(__dirname, "../assets");
const RAW = "raw@example.com", OTHER = "other@example.com", WS = "466edcfc", WS2 = "99887766";
const SEAT = RAW + " · Team", TWIN = SEAT + " · " + WS, PEER = OTHER + " · Team · " + WS, THIRD = SEAT + " · " + WS2;
const SOLO = "solo@example.com", PERSONAL = SOLO + " · 9f8e7d6c (2)";
const login = (user, plan, active) => ({ user, plan, active, on: true });
const codex = { icon: "openai", chat: "", responses: "", anthropic: "", catalog: "", agents: [], fallback: [], headers: {}, keyList: [], proxy: "", models: [{ id: "gpt-5.5", name: "", on: true }],
  id: "codex", name: "Codex", account: { agent: "codex", agentName: "Codex", user: SEAT, plan: "team", logins: [login(SEAT, "team", true), login(TWIN, "team"), login(PEER, "team"), login(THIRD, "team"), login(PERSONAL, "plus")] } };
const providers = () => ({ providers: [codex], presets: [], excluded: [], gateway: { running: true, window: true } });
const quota = (user, plan, used = 30) => ({ provider: "codex", name: "Codex", icon: "openai", plan, user, windows: [{ name: "5 hours", used }, { name: "7 days", used }], resets: { count: 1 } });
const quotas = () => [quota(SEAT, "Team", 10), quota(TWIN, "Team", 20), quota(PEER, "Team", 100), quota(THIRD, "Team", 0), quota(PERSONAL, "Plus", 30)];

function serve(lang, panel) {
  const settings = { theme: "light", lang, tray: "panel", quotaLeft: false, currency: "usd" };
  return async (route) => {
    const url = new URL(route.request().url());
    const json = (data) => route.fulfill({ json: data });
    if (url.pathname === "/boot.js") return route.fulfill({ contentType: "text/javascript", body: `window.bootPrefs = {lang:${JSON.stringify(lang)},theme:"light",web:${!panel}};` });
    if (url.pathname === "/wails/runtime.js") return route.fulfill({ contentType: "text/javascript", body: "export const Window = {};" });
    if (url.pathname === "/api/state") return json({ agents: [], profiles: [], settings });
    if (url.pathname === "/api/settings") return json(settings);
    if (url.pathname === "/api/providers") return json(providers());
    if (url.pathname === "/api/usage/quotas") return json(quotas());
    if (url.pathname === "/api/groups") return json({ groups: [], models: [] });
    if (url.pathname === "/api/plugins") return json({ plugins: [] });
    if (url.pathname === "/api/login/usage") return json({});
    if (url.pathname.startsWith("/api/")) return json({});
    const file = path.join(assets, url.pathname === "/" ? "index.html" : url.pathname);
    const contentType = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".svg": "image/svg+xml", ".png": "image/png" }[path.extname(file)];
    try { await route.fulfill({ body: await fs.readFile(file), contentType }); } catch { await route.fulfill({ status: 404, body: "" }); }
  };
}

// what of an element is in sight: its text and every tooltip in it
const seen = (loc) => loc.evaluate((e) => [e.textContent, ...[e, ...e.querySelectorAll("[title]")].map((x) => x.title || "")].join(" | "));

for (const engine of (process.env.BROWSER ? [process.env.BROWSER] : ["chromium", "webkit"])) {
  for (const width of [1100, 420]) {
    test(`${engine} ${width}: Hide accounts hides workspace badges and isolates per-account eyes across view switches`, async (t) => {
      const browser = await (engine === "webkit" ? webkit.launch() : chromium.launch({ channel: "chromium" }));
      t.after(() => browser.close());
      const ctx = await browser.newContext({ viewport: { width, height: 800 }, reducedMotion: "reduce" });
      await ctx.addInitScript(() => {
        localStorage.setItem("magpie.quotaLayout", "wide");
        localStorage.setItem("magpie.maskProviders", "0");
      });
      const page = await ctx.newPage();
      page.setDefaultTimeout(5000);
      page.setDefaultNavigationTimeout(60000);
      const errors = [];
      page.on("pageerror", (e) => errors.push(e.message));
      await page.route("**/*", serve("en", false));
      await page.goto("http://magpie.test/?view=usage");
      await page.locator(".subscription-account .ws-pill").first().waitFor();
      const view = page.locator("#view-usage");
      const pills = () => view.locator(".ws-pill").allTextContents();
      const before = await pills();
      assert.ok(before.some((p) => p.includes(WS)), "the badge is drawn: " + before);

      await page.evaluate(() => hideAccounts.set(true));
      await page.waitForFunction(() => document.querySelector("#view-usage .user-base .pii"));
      const now = await seen(view);
      for (const part of [RAW, OTHER, WS, WS2, SOLO, "9f8e7d6c"]) assert.ok(!now.includes(part), part + " is hidden, its tooltips too: " + now);

      // drawn again by a refresh, it stays hidden
      await page.evaluate(() => renderQuotas());
      for (const part of [WS, WS2, "9f8e7d6c"]) assert.ok(!(await seen(view)).includes(part), part + " stays hidden after redraw");

      // clicking the eye on TWIN ("raw@example.com · Team · 466edcfc") shows ONLY TWIN:
      // PEER (same workspace WS, different email) and SEAT/THIRD (same email RAW) stay hidden!
      const rowOf = (u) => view.locator(`.subscription-account[data-card="codex|${u}"]`);
      const checkIsolated = async (stage) => {
        const twinSeen = await seen(rowOf(TWIN));
        assert.ok(twinSeen.includes(RAW) && twinSeen.includes(WS), `${stage}: TWIN is shown: ${twinSeen}`);
        const peerSeen = await seen(rowOf(PEER));
        assert.ok(!peerSeen.includes(OTHER) && !peerSeen.includes(WS), `${stage}: PEER stays fully hidden (no WS leak): ${peerSeen}`);
        const seatSeen = await seen(rowOf(SEAT));
        assert.ok(!seatSeen.includes(RAW), `${stage}: SEAT stays hidden (no email leak): ${seatSeen}`);
        const thirdSeen = await seen(rowOf(THIRD));
        assert.ok(!thirdSeen.includes(RAW) && !thirdSeen.includes(WS2), `${stage}: THIRD stays hidden: ${thirdSeen}`);
        assert.ok(!(await seen(rowOf(PERSONAL))).includes("9f8e7d6c"), `${stage}: PERSONAL stays hidden`);
      };

      await rowOf(TWIN).locator(".acct-eye").evaluate((b) => b.click());
      await checkIsolated("after eye click");

      // switching to Providers (unmasked) and back to Usage keeps isolation intact
      await page.evaluate(() => show("providers"));
      await page.waitForFunction(() => !document.body.classList.contains("masked"));
      await page.evaluate(() => show("usage"));
      await page.waitForFunction(() => document.body.classList.contains("masked"));
      await checkIsolated("after providers -> usage switch");

      // opening a second eye (THIRD) and closing TWIN keeps THIRD shown and re-hides TWIN
      await rowOf(THIRD).locator(".acct-eye").evaluate((b) => b.click());
      await rowOf(TWIN).locator(".acct-eye").evaluate((b) => b.click());
      assert.ok((await seen(rowOf(THIRD))).includes(RAW) && (await seen(rowOf(THIRD))).includes(WS2), "THIRD stays shown when TWIN closes");
      assert.ok(!(await seen(rowOf(TWIN))).includes(RAW) && !(await seen(rowOf(TWIN))).includes(WS), "TWIN is hidden again");

      await page.evaluate(() => hideAccounts.set(false, true));
      assert.deepEqual(await pills(), before);
      assert.deepEqual(errors, []);
    });
  }
}

// A name learnt after the page was masked is hidden everywhere on it, not
// only in the part drawn again first: that part's masking used up the change
// to the names, and the rest stayed bare even after switching views.
for (const engine of (process.env.BROWSER ? [process.env.BROWSER] : ["chromium", "webkit"])) {
  test(`${engine}: a name learnt late is hidden where nothing was drawn again`, async (t) => {
    const browser = await (engine === "webkit" ? webkit.launch() : chromium.launch({ channel: "chromium" }));
    t.after(() => browser.close());
    const page = await browser.newPage({ viewport: { width: 1100, height: 800 }, reducedMotion: "reduce" });
    await page.route("**/*", serve("en", false));
    await page.goto("http://magpie.test/?view=usage");
    await page.locator(".subscription-account .ws-pill").first().waitFor();
    await page.evaluate(() => {
      hideAccounts.set(true, true);
      const still = document.createElement("div"), drawn = document.createElement("div");
      still.id = "still"; still.textContent = "used by late-seat today"; still.title = "late-seat";
      drawn.id = "drawn";
      document.querySelector("#view-usage").append(still, drawn);
    });
    const still = page.locator("#still");
    assert.ok((await seen(still)).includes("late-seat"), "no account is named so yet");
    await page.evaluate(() => { noteAccounts({ quotas: [{ user: "late-seat" }] }); document.querySelector("#drawn").textContent = "drawn"; });
    await page.waitForFunction(() => document.querySelector("#still .pii"));
    assert.ok(!(await seen(still)).includes("late-seat"), "hidden, its tooltip too: " + await seen(still));
    await page.evaluate(() => hideAccounts.set(false, true));
    assert.equal(await still.textContent(), "used by late-seat today");
    assert.equal(await still.getAttribute("title"), "late-seat");
  });
}
