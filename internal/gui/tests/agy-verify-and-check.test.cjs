// Verifies Antigravity sign-in verification links (waiting + failed, selectable
// text, open + copy), Providers account check + single-account test request,
// quota verification actions, and Routing resting row copy verification link.
const assert = require("node:assert/strict");
const fs = require("node:fs/promises");
const path = require("node:path");
const { test } = require("node:test");
const { chromium } = require("playwright");

const assets = path.resolve(__dirname, "../assets");
const VERIFY_URL = "https://accounts.google.com/signin/continue?sarp=1&scc=1&plt=test";

function makeServer(lang, theme, opts = {}) {
  const opened = [];
  const copied = [];
  const checked = [];
  const tested = [];
  let signinPolls = 0;

  const providersData = {
    providers: [{
      id: "antigravity",
      name: "Antigravity",
      icon: "antigravity-color",
      chat: "", responses: "", anthropic: "", catalog: "", routing: "",
      ready: true,
      models: [{ id: "gemini-3-flash", name: "Gemini 3 Flash", on: true }],
      agents: [], fallback: [], headers: {}, keyList: [],
      account: {
        agent: "antigravity",
        agentName: "Antigravity",
        user: "ok@example.com",
        plan: "Google AI Pro",
        logins: [
          { user: "ok@example.com", plan: "Google AI Pro", active: true, on: true },
          { user: "verify@example.com", plan: "Google AI Pro", active: false, on: true },
          { user: "tos@example.com", plan: "", active: false, on: true },
        ],
      },
    }],
    presets: [],
    excluded: [],
    gateway: { running: true, window: true },
  };

  const handler = async (route) => {
    const req = route.request();
    const url = new URL(req.url());
    const json = (data) => route.fulfill({ json: data });

    if (url.pathname === "/boot.js") {
      return route.fulfill({
        contentType: "text/javascript",
        body: `window.bootPrefs = {lang:${JSON.stringify(lang)},theme:${JSON.stringify(theme)},web:false};`,
      });
    }
    if (url.pathname === "/wails/runtime.js") {
      return route.fulfill({ contentType: "text/javascript", body: "export const Window = {};" });
    }
    if (url.pathname === "/api/state") {
      return json({ agents: [], profiles: [], settings: { lang, theme } });
    }
    if (url.pathname === "/api/plugins") return json({ plugins: [] });
    if (url.pathname === "/api/groups") return json({ groups: [] });
    if (url.pathname === "/api/providers" && req.method() === "GET") return json(providersData);
    if (url.pathname === "/api/provider/test" && req.method() === "POST") {
      const body = JSON.parse(req.postData() || "{}");
      tested.push(body);
      if (body.user === "verify@example.com") {
        return json({
          results: [{
            account: body.user,
            protocol: "codeassist",
            ok: false,
            status: 403,
            ms: 142,
            model: "gemini-3-flash",
            error: `Antigravity: Verify your account to continue. — this Google account needs to be verified: open ${VERIFY_URL} in a browser, then try again`,
          }],
          provider: providersData.providers[0],
        });
      }
      return json({
        results: [{ account: body.user, protocol: "codeassist", ok: true, status: 200, ms: 95, model: "gemini-3-flash" }],
        provider: providersData.providers[0],
      });
    }
    if (url.pathname === "/api/providers" && req.method() === "POST") {
      return json(providersData);
    }
    if (url.pathname === "/api/login/usage") {
      return json({
        "ok@example.com": { provider: "antigravity", user: "ok@example.com", windows: [{ name: "Gemini · 5 hours", used: 18 }] },
        "verify@example.com": {
          provider: "antigravity",
          user: "verify@example.com",
          error: `Antigravity: Verify your account to continue. — this Google account needs to be verified: open ${VERIFY_URL} in a browser, then try again`,
          windows: [],
        },
        "tos@example.com": {
          provider: "antigravity",
          user: "tos@example.com",
          error: "Antigravity: This service has been disabled in this account for violation of Terms of Service.",
          windows: [],
        },
      });
    }
    if (url.pathname === "/api/login/check" && req.method() === "POST") {
      const body = JSON.parse(req.postData() || "{}");
      checked.push(body);
      return json({
        results: [
          { agent: "antigravity", user: "ok@example.com", track: "unified", status: "ok", ok: true, message: "4 models available", ms: 120 },
          { agent: "antigravity", user: "verify@example.com", track: "unified", status: "verify_required", ok: false, verifyURL: VERIFY_URL, message: "Antigravity: Verify your account to continue.", ms: 145 },
          { agent: "antigravity", user: "tos@example.com", track: "legacy", status: "suspended", ok: false, message: "This service has been disabled in this account for violation of Terms of Service.", ms: 90 },
        ],
      });
    }
    if (url.pathname === "/api/signin" && req.method() === "POST") {
      signinPolls = 0;
      return json({
        id: "agy-1",
        agent: "antigravity",
        state: "waiting",
        url: "https://accounts.google.com/o/oauth2/auth?client_id=test&state=s1",
        pasteCode: true,
        opened: false,
      });
    }
    if (url.pathname === "/api/signin/agy-1") {
      signinPolls++;
      if (opts.failOnPoll && signinPolls >= opts.failOnPoll) {
        return json({
          id: "agy-1",
          agent: "antigravity",
          state: "failed",
          url: "https://accounts.google.com/o/oauth2/auth?client_id=test&state=s1",
          verifyURL: VERIFY_URL,
          error: `Antigravity: Verify your account to continue. — this Google account needs to be verified: open ${VERIFY_URL} in a browser, then try again`,
        });
      }
      return json({
        id: "agy-1",
        agent: "antigravity",
        state: "waiting",
        url: "https://accounts.google.com/o/oauth2/auth?client_id=test&state=s1",
        verifyURL: VERIFY_URL,
        pasteCode: true,
        opened: false,
      });
    }
    if (url.pathname === "/api/open" && req.method() === "POST") {
      opened.push(JSON.parse(req.postData() || "{}").url);
      return json({});
    }
    if (url.pathname === "/api/copy" && req.method() === "POST") {
      copied.push(JSON.parse(req.postData() || "{}").text);
      return json({});
    }
    if (url.pathname === "/api/gateway/trace") {
      if (url.searchParams.get("wait")) await new Promise((r) => setTimeout(r, 20e3));
      const now = new Date();
      return json({
        mine: true,
        now: now.toISOString(),
        seq: 1,
        totals: { requests: 1, rerouted: 0, errors: 1 },
        routes: [{
          id: 1, seq: 1, time: now.toISOString(), agent: "claude", model: "antigravity/gemini-3-flash", provider: "antigravity",
          order: [{
            id: "antigravity@verify@example.com", provider: "antigravity", name: "Antigravity", user: "verify@example.com",
            kind: "account", model: "gemini-3-flash",
            rest: { key: "k1", why: "verify", until: new Date(now.getTime() + 1800e3).toISOString(), link: VERIFY_URL },
          }],
          tries: [{
            id: "antigravity@verify@example.com", model: "gemini-3-flash", start: now.toISOString(), done: true,
            status: 403, ms: 88, fail: "verify", error: "Verify your account",
          }],
          done: true, status: 403, error: "Verify your account", ms: 88,
        }],
      });
    }
    if (url.pathname.startsWith("/api/")) return json({});

    const file = path.join(assets, url.pathname === "/" ? "index.html" : url.pathname);
    const contentType = {
      ".html": "text/html",
      ".js": "text/javascript",
      ".css": "text/css",
      ".svg": "image/svg+xml",
      ".png": "image/png",
    }[path.extname(file)] || "application/octet-stream";
    await route.fulfill({ body: await fs.readFile(file), contentType });
  };

  return { handler, opened, copied, checked, tested };
}

test("Antigravity account check, single-account deep test, and selectable/copyable verification links", async (t) => {
  const shotDir = process.env.SHOT_DIR || "";
  if (shotDir) await fs.mkdir(shotDir, { recursive: true });

  for (const [lang, theme, width] of [["zh", "light", 1100], ["zh", "dark", 1100], ["en", "light", 420]]) {
    const browser = await chromium.launch();
    t.after(() => browser.close());
    const context = await browser.newContext({ viewport: { width, height: 860 }, reducedMotion: "reduce" });
    const page = await context.newPage();
    page.setDefaultTimeout(6000);
    const pageErrors = [];
    page.on("pageerror", (e) => pageErrors.push(e.message));

    const srv = makeServer(lang, theme, { failOnPoll: 2 });
    await page.route("**/*", srv.handler);

    await page.goto("http://magpie.test/?view=providers");
    // Open Antigravity editor.
    await page.locator(".row", { hasText: "Antigravity" }).first().click();
    await page.locator(".accts .acc").first().waitFor();

    // 1. Account quota error row has inline Open verification + Copy button AND selectable text.
    const verifyRow = page.locator(".accts .acc", { hasText: "verify@example.com" });
    const inlineVerify = verifyRow.locator(".aq .verify-inline");
    await inlineVerify.waitFor();
    const aqSelect = await verifyRow.locator(".aq .aq-none").evaluate((e) => getComputedStyle(e).userSelect);
    assert.equal(aqSelect, "text");
    await inlineVerify.locator(".quota-fix").click();
    assert.equal(srv.opened.at(-1), VERIFY_URL);
    await inlineVerify.locator("button.copy").click();
    assert.equal(srv.copied.at(-1), VERIFY_URL);

    // 2. Click "Check accounts for issues" -> POST /api/login/check -> inline tags beside accounts + abnormal detail/verify link.
    const okRow = page.locator(".accts .acc", { hasText: "ok@example.com" });
    const checkBtn = page.locator(".accts button", { hasText: lang === "zh" ? "检查异常账号" : "Check accounts for issues" });
    await checkBtn.click();
    await okRow.locator(".acc-line .agy-check-tag.ok").waitFor();
    assert.equal(await okRow.locator(".agy-check-line").count(), 0);
    await verifyRow.locator(".acc-line .agy-check-tag.warn").waitFor();
    await verifyRow.locator(".agy-check-line .verify-link").waitFor();
    assert.equal(srv.checked.length, 1);
    assert.equal(srv.checked[0].force, true, "a check by hand asks Google, not only the rest");
    const msgSelect = await verifyRow.locator(".agy-check-msg").evaluate((e) => getComputedStyle(e).userSelect);
    assert.equal(msgSelect, "text");
    await verifyRow.locator(".agy-check-line .verify-link button.copy").click();
    assert.equal(srv.copied.at(-1), VERIFY_URL);
    await verifyRow.locator(".agy-check-line .verify-link button.link").click();
    assert.equal(srv.opened.at(-1), VERIFY_URL);

    if (shotDir) {
      await page.screenshot({ path: path.join(shotDir, `providers-check-${lang}-${theme}-${width}.png`), fullPage: false });
      await verifyRow.screenshot({ path: path.join(shotDir, `account-row-verify-${lang}-${theme}-${width}.png`) });
    }

    // 3. Single-account deep test under ⋯ tools menu.
    await verifyRow.locator("button.acc-more").click();
    const testBtn = verifyRow.locator(".acc-tools button", { hasText: lang === "zh" ? "单号实测" : "Test request" });
    await Promise.all([page.waitForResponse((r) => r.url().endsWith("/api/provider/test")), testBtn.click()]);
    await page.waitForFunction(() => document.querySelectorAll(".agy-check-line").length >= 1);
    assert.equal(srv.tested.length, 1);
    assert.equal(srv.tested[0].user, "verify@example.com");

    // 4. Sign-in flow: risk confirm -> waiting with live verifyURL -> failed with selectable .signing .s + copy/open verify link.
    const addBtn = page.locator(".accts button", { hasText: lang === "zh" ? "添加另一个" : "Add another" });
    await addBtn.click();
    const riskContinue = page.locator(".signing button.primary");
    if (await riskContinue.count()) await riskContinue.click();

    // Waiting state receives live verifyURL on poll 1, then failed on poll 2.
    const failedBox = page.locator(".signing.failed");
    await failedBox.waitFor({ timeout: 5000 });
    const failedSelect = await failedBox.locator(".s").evaluate((e) => getComputedStyle(e).userSelect);
    assert.equal(failedSelect, "text");
    await failedBox.locator(".verify-link button.copy").click();
    assert.equal(srv.copied.at(-1), VERIFY_URL);
    await failedBox.locator(".verify-link button.link").click();
    assert.equal(srv.opened.at(-1), VERIFY_URL);

    if (shotDir) {
      await failedBox.screenshot({ path: path.join(shotDir, `signin-failed-verify-${lang}-${theme}-${width}.png`) });
    }

    // 5. Routing resting row shows both Open verification and Copy verification link.
    await page.goto("http://magpie.test/?view=routing");
    const openVer = page.locator(".rt-act .fix button", { hasText: lang === "zh" ? "打开验证" : "Open verification" }).first();
    await openVer.waitFor();
    const copyVer = page.locator(".rt-act .fix button", { hasText: lang === "zh" ? "复制验证链接" : "Copy verification link" }).first();
    await copyVer.waitFor();
    await copyVer.click();
    assert.equal(srv.copied.at(-1), VERIFY_URL);

    assert.deepEqual(pageErrors, []);
  }
});
