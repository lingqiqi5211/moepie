// Run with Node's test runner and Playwright on the module path; see README.md.
// The Gateway page's address row (its API switch, address and copy apart and
// on one line), the Default model limit field (no native arrows, one focus
// ring), and an allowance's colour: at 75% or more it is amber only when used
// faster than an even pace, or when no pace is known, on its card and in the
// strip over several accounts. API faked; MAGPIE_ASSETS selects older assets
// to see it fail, ARTIFACT_DIR keeps screenshots.
const assert = require("node:assert/strict");
const fs = require("node:fs/promises");
const path = require("node:path");
const { test } = require("node:test");
const { chromium, webkit } = require("playwright");
const assets = process.env.MAGPIE_ASSETS || path.resolve(__dirname, "../assets");
const H = 3600e3, iso = (ms) => new Date(ms).toISOString();

function serve(theme, store = {}) {
  const now = Date.now();
  // a week with `gone` of it past
  const week = (used, gone) => ({ name: "Weekly", used, startsAt: iso(now - gone * 168 * H), resetsAt: iso(now + (1 - gone) * 168 * H) });
  const one = (provider, w) => ({ provider, name: provider, icon: "generic", readAt: iso(now), windows: [w] });
  const two = (provider, a, b) => [a, b].map((w, i) => ({ provider, name: provider, icon: "generic", plan: "Plus", user: `u${i}@x.com`, readAt: iso(now), windows: [w] }));
  const quotas = [one("slow", week(80, 0.9)), one("fast", week(80, 0.5)), one("unknown", { name: "Weekly", used: 80 }),
    ...two("slows", week(78, 0.9), week(82, 0.9)), ...two("fasts", week(78, 0.5), week(82, 0.5))];
  const gateway = { running: true, window: true, url: "http://127.0.0.1:3425", lan: true, lanURLs: ["http://192.168.10.132:3425", "http://172.18.0.1:3425"] };
  const settings = { lang: "zh", theme, tray: "panel", quotaLeft: false, currency: "usd", textSize: 100, trayUsageEvery: 3, redactWords: [], workbuddyCheckins: [], visionModels: [], imageGenModels: [],
    lan: true, lanURLs: gateway.lanURLs, version: "test", dir: "~/.config/magpie", gateway: gateway.url, fx: { rate: 7.2, at: iso(now) }, defaultModelLimit: 24, effectiveModelLimit: 24 };
  return async (route) => {
    const url = new URL(route.request().url()), json = (data) => route.fulfill({ json: data });
    if (url.pathname === "/boot.js") return route.fulfill({ contentType: "text/javascript", body: `window.bootPrefs={lang:"zh",theme:"${theme}",web:false};` + Object.entries(store).map(([k, v]) => `localStorage.setItem(${JSON.stringify(k)},${JSON.stringify(v)});`).join("") });
    if (url.pathname === "/wails/runtime.js") return route.fulfill({ contentType: "text/javascript", body: "export const Window = {};" });
    if (url.pathname === "/api/state") return json({ agents: [], profiles: [], settings });
    if (url.pathname === "/api/settings") return json(settings);
    if (url.pathname === "/api/providers") return json({ providers: [], presets: [], excluded: [], gateway });
    if (url.pathname === "/api/usage/quotas") return json(quotas);
    if (url.pathname.startsWith("/api/usage/quotas/history")) return json([]);
    if (url.pathname === "/api/usage") return json({ calls: 0, input: 0, output: 0, cost: 0, agents: [], accounts: [], models: [], series: [], days: [] });
    if (url.pathname === "/api/groups") return json({ groups: [], models: [] });
    if (url.pathname === "/api/plugins") return json({ plugins: [] });
    if (url.pathname.startsWith("/api/")) return json({});
    try {
      const file = path.join(assets, url.pathname === "/" ? "index.html" : url.pathname);
      await route.fulfill({ body: await fs.readFile(file), contentType: { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".svg": "image/svg+xml", ".png": "image/png" }[path.extname(file)] });
    } catch { await route.fulfill({ status: 404, body: "" }); }
  };
}

for (const engine of (process.env.BROWSER ? [process.env.BROWSER] : ["chromium", "webkit"])) {
  const open = async (t, theme, width, store) => {
    const b = await (engine === "webkit" ? webkit.launch() : chromium.launch({ channel: "chromium" }));
    t.after(() => b.close());
    const p = await b.newPage({ viewport: { width, height: 900 }, deviceScaleFactor: 2, reducedMotion: "reduce" });
    p.setDefaultTimeout(8000);
    const errors = []; p.on("pageerror", (e) => errors.push(e.message));
    t.after(() => assert.deepEqual(errors, []));
    await p.route("**/*", serve(theme, store));
    return p;
  };
  const shot = async (loc, name) => {
    if (!process.env.ARTIFACT_DIR) return;
    await fs.mkdir(process.env.ARTIFACT_DIR, { recursive: true });
    await loc.screenshot({ path: path.join(process.env.ARTIFACT_DIR, `${name}-${engine}.png`) });
  };

  for (const width of [1100, 420]) test(`${engine} ${width}: the address row's parts stand apart, on one line`, async (t) => {
    const p = await open(t, "light", width);
    await p.goto("http://magpie.test/?view=gateway");
    const row = p.locator("#gatewayLan .lan-address-row");
    await row.waitFor();
    await p.waitForTimeout(100);
    await shot(p.locator("#gatewayLan"), `address-${width}`);
    const r = await row.evaluate((e) => {
      const box = (q) => { const { left, right, top, bottom } = e.querySelector(q).getBoundingClientRect(); return { left, right, mid: (top + bottom) / 2 }; };
      const o = e.getBoundingClientRect();
      return { segs: box(".segs"), pick: box(".lan-interface"), copy: box(".lan-copy button"), icon: box(".lan-copy svg"), left: o.left, right: o.right };
    });
    if (width > 600) {
      assert.ok(r.pick.left - r.segs.right >= 6, `switch and address apart: ${r.pick.left - r.segs.right}`);
      assert.ok(Math.abs(r.segs.mid - r.pick.mid) <= 1, "switch and address on one line");
    }
    assert.equal(await row.locator(".name").evaluate((e) => e.scrollWidth > e.clientWidth), false, "the row's name is whole");
    assert.ok(Math.abs(r.copy.mid - r.pick.mid) <= 1, `copy level with the address: ${r.copy.mid - r.pick.mid}`);
    for (const k of ["segs", "pick", "copy"]) assert.ok(r[k].left >= r.left && r[k].right <= r.right, `${k} inside the row`);
  });

  for (const theme of ["light", "dark"]) test(`${engine} ${theme}: the model limit has one focus ring and no arrows`, async (t) => {
    const p = await open(t, theme, 1000);
    await p.goto("http://magpie.test/?view=settings&tab=models");
    const field = p.locator("#defaultModelLimitRow input");
    await field.waitFor();
    await field.focus();
    await p.waitForTimeout(250);
    await shot(p.locator("#defaultModelLimitRow"), `limit-${theme}`);
    const s = await field.evaluate((e) => ({ outline: getComputedStyle(e).outlineStyle, shadow: getComputedStyle(e).boxShadow }));
    assert.equal(s.outline, "none");
    assert.notEqual(s.shadow, "none");
    // where the native up arrow would be
    const b = await field.boundingBox();
    for (const dx of [4, 8, 12, 16]) await p.mouse.click(b.x + b.width - dx, b.y + b.height * 0.35);
    assert.equal(await field.inputValue(), "24", "a click at the field's end steps nothing");
  });

  for (const [style, layout] of [["water", "wide"], ["ring", "multi"], ["segs", "wide"], ["slim", "multi"]]) test(`${engine} ${style} ${layout}: amber follows the pace`, async (t) => {
    const p = await open(t, "light", 1200, { "magpie.quotaStyle": style, "magpie.quotaLayout": layout });
    await p.goto("http://magpie.test/?view=usage");
    await p.locator('.subscription-card[data-key="fasts"] .quota-all-w').first().waitFor();
    await p.waitForTimeout(200);
    await shot(p.locator("#subscriptionUsage"), `pace-${style}-${layout}`);
    const got = await p.evaluate(() => Object.fromEntries(["slow", "fast", "unknown", "slows", "fasts"].map((k) => {
      const card = document.querySelector(`.subscription-card[data-key="${k}"]`);
      return [k, { amber: rgItem(card.querySelector(".quota")).warn, strip: card.querySelector(".quota-all-w")?.classList.contains("warn") }];
    })));
    assert.deepEqual({ slow: got.slow.amber, fast: got.fast.amber, unknown: got.unknown.amber }, { slow: false, fast: true, unknown: true });
    // the opened meter is coloured as the folded one is
    if (style !== "slim") {
      const open = (k) => p.evaluate(([k, style]) => {
        const q = document.querySelector(`.subscription-card[data-key="${k}"] .quota-windows:not(.brief) .quota`);
        const probe = document.createElement("i"); probe.style.color = "var(--amber)"; q.append(probe);
        const amber = getComputedStyle(probe).color; probe.remove();
        return getComputedStyle(q.querySelector({ water: ".qw-num", ring: ".q-ring-fig", segs: ".q-segs-fig" }[style])).color === amber;
      }, [k, style]);
      assert.deepEqual([await open("slow"), await open("fast"), await open("fasts")], [false, true, true]);
    }
    assert.deepEqual({ slows: got.slows.strip, fasts: got.fasts.strip }, { slows: false, fasts: true });
  });
}
