// Run with Node's test runner and Playwright on the module path; see README.md.
// Regression checks:
// 1. Usage Overview wide-full table rows keep .plan flush-right on line 1 even
//    with a long email + "Google AI Ultra" + "Every model" button, and keep
//    .acct-eye adjacent to the email on line 1.
// 2. Providers page account refresh syncs updated subscription plan badges
//    immediately from /api/login/usage.
const assert = require("node:assert/strict");
const fs = require("node:fs/promises");
const path = require("node:path");
const { test } = require("node:test");
const { chromium, webkit } = require("playwright");

const assets = path.resolve(__dirname, "../assets");

function antigravityQuotas() {
  const now = Date.now();
  const h5 = new Date(now + 4 * 3600e3).toISOString();
  const d7 = new Date(now + 6 * 86400e3).toISOString();
  const make = (user, plan, modelCount) => {
    const wins = [
      { name: "Gemini · 5 hours", used: 0, resetsAt: h5, aside: true },
      { name: "Gemini · 7 days", used: 20, resetsAt: d7, aside: true },
      { name: "Claude & GPT · 5 hours", used: 0, resetsAt: h5, aside: true },
      { name: "Claude & GPT · 7 days", used: 0, resetsAt: d7, aside: true },
    ];
    for (let i = 0; i < modelCount; i++) {
      wins.push({ name: `Model ${i + 1}`, model: `gemini-model-${i + 1}`, family: "Gemini", pool: "Gemini Models", used: 0, resetsAt: h5 });
    }
    return { provider: "antigravity", name: "Antigravity", icon: "antigravity", user, plan, windows: wins };
  };
  return [
    make("short@gmail.com", "Google AI Pro", 28),
    make("second.account@example.org", "Google AI Pro", 28),
    make("third.account@example.org", "Google AI Pro", 28),
    make("fourth.account@example.org", "Google AI Pro", 15),
    make("very.long.ultra.subscription.account@subdomain.example.org", "Google AI Ultra", 15),
  ];
}

function serve(state) {
  const settings = { theme: "dark", lang: "zh", quotaLeft: true, currency: "usd", quotaWide: true, hideAccounts: true };
  return async (route) => {
    const url = new URL(route.request().url());
    const json = (body) => route.fulfill({ json: body });
    if (url.pathname === "/boot.js") return route.fulfill({ contentType: "text/javascript", body: 'window.bootPrefs = {lang:"zh",theme:"dark",web:false};' });
    if (url.pathname === "/wails/runtime.js") return route.fulfill({ contentType: "text/javascript", body: "export const Window = {};" });
    if (url.pathname === "/api/state") return json({ agents: [], profiles: [], settings });
    if (url.pathname === "/api/settings") return json(settings);
    if (url.pathname === "/api/usage") return json({ calls: 0, errors: 0, input: 0, output: 0, cost: 0, series: [], agents: [], models: [] });
    if (url.pathname === "/api/usage/quotas") return json(antigravityQuotas());
    if (url.pathname === "/api/usage/quotas/history") return json([]);
    if (url.pathname === "/api/groups") return json({ groups: [], pools: [] });
    if (url.pathname === "/api/providers") {
      return json({
        providers: [{
          id: "antigravity",
          name: "Antigravity",
          icon: "antigravity",
          ready: true,
          models: [{ id: "gemini-2.5-pro", name: "Gemini 2.5 Pro", on: true }],
          agents: [],
          fallback: [],
          headers: {},
          keyList: [],
          account: {
            agent: "antigravity",
            agentName: "Antigravity",
            user: "alice@example.com",
            plan: "Google AI Pro",
            logins: [
              { user: "alice@example.com", plan: "Google AI Pro", active: true, on: true },
              { user: "bob@example.com", plan: "Google AI Pro", active: false, on: true },
            ],
          },
        }],
        presets: [],
        excluded: [],
        gateway: { running: true, window: true },
      });
    }
    if (url.pathname === "/api/usage/quotas/refresh") {
      state.refreshed = true;
      return json([]);
    }
    if (url.pathname === "/api/login/usage") {
      const plan = state.refreshed ? "Google AI Ultra" : "Google AI Pro";
      return json({
        "alice@example.com": { provider: "antigravity", user: "alice@example.com", plan, asOf: new Date().toISOString(), windows: [{ name: "5h", used: 10 }] },
        "bob@example.com": { provider: "antigravity", user: "bob@example.com", plan: "Google AI Pro", asOf: new Date().toISOString(), windows: [{ name: "5h", used: 0 }] },
      });
    }
    if (url.pathname === "/api/window/fit") return route.fulfill({ status: 204 });
    if (url.pathname.startsWith("/api/")) return json({});
    const file = path.join(assets, url.pathname === "/" ? "index.html" : url.pathname);
    const contentType = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".svg": "image/svg+xml", ".png": "image/png" }[path.extname(file)];
    try { await route.fulfill({ body: await fs.readFile(file), contentType }); } catch { await route.fulfill({ status: 404 }); }
  };
}

for (const engine of (process.env.BROWSER ? [process.env.BROWSER] : ["chromium", "webkit"])) {
test(`${engine}: wide-full table keeps long-email Google AI Ultra flush-right on line 1 and Providers refresh updates plan badge`, async (t) => {
  const browser = await (engine === "webkit" ? webkit.launch() : chromium.launch({ channel: "chromium" }));
  t.after(() => browser.close());
  const page = await (await browser.newContext({ viewport: { width: 1180, height: 820 }, reducedMotion: "reduce" })).newPage();
  page.setDefaultTimeout(8000);
  const errors = [];
  page.on("pageerror", (e) => errors.push(e.message));

  const state = { refreshed: false };
  await page.addInitScript(() => {
    localStorage.setItem("magpie.quotaLayout", "wide");
    localStorage.setItem("magpie.hideAccounts", "1");
  });
  await page.route("**/*", serve(state));
  await page.goto("http://magpie.test/?view=usage");
  await page.locator("#subscriptionUsage .subscription-card.wide-full .v4-acct-row.v4-row-grid").nth(3).waitFor();
  const openFold = page.locator("#subscriptionUsage .subscription-card.wide-full .v4-acct-row.open .quota-acct-fold");
  if (await openFold.count()) await openFold.first().click();
  await page.locator("#subscriptionUsage .subscription-card.wide-full .v4-acct-row.v4-row-grid").nth(4).waitFor();
  await page.waitForTimeout(150);

  const layout = await page.evaluate(() => {
    const rows = [...document.querySelectorAll("#subscriptionUsage .subscription-card.wide-full .v4-acct-row.v4-row-grid")];
    return rows.map((row) => {
      const acct = row.querySelector(":scope > .subscription-account.brief");
      const head = acct.querySelector(":scope > .v4-acct-head");
      const user = head.querySelector(".user");
      const eye = head.querySelector(".acct-eye");
      const plan = head.querySelector(".plan");
      const every = acct.querySelector(":scope > .quota-every");
      const hr = head.getBoundingClientRect();
      const ur = user.getBoundingClientRect();
      const er = eye?.getBoundingClientRect();
      const pr = plan.getBoundingClientRect();
      const evr = every?.getBoundingClientRect();
      return {
        planText: plan.textContent.trim(),
        dots: acct.querySelectorAll(".v4-dot").length,
        heads: acct.querySelectorAll(".v4-acct-head").length,
        userTop: ur.top,
        userRight: ur.right,
        userLeft: ur.left,
        userTruncated: user.scrollWidth > user.clientWidth,
        eyeGap: er && er.width > 0 ? er.left - ur.right : null,
        planTop: pr.top,
        planRight: pr.right,
        planHeight: pr.height,
        headBottom: hr.bottom,
        everyTop: evr?.top ?? null,
        everyLeft: evr?.left ?? null,
      };
    });
  });

  assert.equal(layout.length, 5);
  const firstRight = layout[0].planRight;
  for (const [i, r] of layout.entries()) {
    assert.equal(r.dots, 1, `row ${i} should have exactly 1 status dot`);
    assert.equal(r.heads, 1, `row ${i} should have exactly 1 .v4-acct-head`);
    assert.ok(Math.abs(r.planTop - r.userTop) < 8, `row ${i} (${r.planText}) wrapped onto a second line: planTop=${r.planTop} userTop=${r.userTop}`);
    assert.ok(Math.abs(r.planRight - firstRight) <= 2, `row ${i} (${r.planText}) misaligned right edge: ${r.planRight} vs ${firstRight}`);
    assert.ok(r.planHeight < 24, `row ${i} (${r.planText}) wrapped internally: height=${r.planHeight}`);
    assert.ok(r.everyTop !== null && r.everyTop >= r.headBottom - 1, `row ${i} .quota-every should sit on line 2 below head`);
    assert.ok(r.everyLeft !== null && Math.abs(r.everyLeft - r.userLeft) < 12, `row ${i} .quota-every should align left under email`);
  }
  assert.equal(layout[4].planText, "Google AI Ultra");
  assert.equal(layout[4].userTruncated, true, "long row 5 email should ellipsize rather than wrap .plan");
  if (layout[0].eyeGap !== null) {
    assert.ok(layout[0].eyeGap >= 0 && layout[0].eyeGap < 20, `row 0 .acct-eye drifted from email: gap=${layout[0].eyeGap}`);
  }

  if (process.env.SAVE_SHOT) {
    await page.locator("#subscriptionUsage .subscription-card.wide-full").first().screenshot({ path: process.env.SAVE_SHOT });
  }

  // Trigger a resize to confirm enhanceUsageLayout stays idempotent.
  await page.setViewportSize({ width: 1080, height: 820 });
  await page.waitForTimeout(150);
  const afterResize = await page.evaluate(() =>
    [...document.querySelectorAll("#subscriptionUsage .subscription-card.wide-full .v4-acct-row.v4-row-grid > .subscription-account.brief")].map((acct) => ({
      dots: acct.querySelectorAll(".v4-dot").length,
      heads: acct.querySelectorAll(".v4-acct-head").length,
    }))
  );
  for (const [i, r] of afterResize.entries()) {
    assert.equal(r.dots, 1, `row ${i} duplicated .v4-dot after resize`);
    assert.equal(r.heads, 1, `row ${i} duplicated .v4-acct-head after resize`);
  }

  // Providers page: clicking an account row's refresh button updates its plan badge in place.
  await page.goto("http://magpie.test/?view=providers");
  await page.locator('.row.provider[data-id="antigravity"]').click();
  const aliceRow = page.locator('.editor .acc[data-account-id="alice@example.com"]');
  await aliceRow.waitFor();
  assert.equal((await aliceRow.locator(".plan").textContent()).trim(), "Google AI Pro");
  await aliceRow.locator(".quota-refresh").click();
  await page.waitForFunction(() => {
    const el = document.querySelector('.editor .acc[data-account-id="alice@example.com"] .plan');
    return el && el.textContent.trim() === "Google AI Ultra";
  });
  assert.equal((await page.locator('.editor .acc[data-account-id="bob@example.com"] .plan').textContent()).trim(), "Google AI Pro");

  assert.equal(errors.length, 0, `unexpected page errors: ${errors.join("; ")}`);
});
}
