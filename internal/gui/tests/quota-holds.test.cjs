// Run with Node's test runner and Playwright on the module path; see README.md.
// Chiao on Discord: an account card's window says what the whole window
// holds, reckoned from what magpie routed through the account in it over
// the share used — "≈ N tokens · ≈ $X" under its reset, in every language,
// at a phone's width too, and in its tooltip how it was reckoned and that
// it reads low if the account is used elsewhere. A window the server didn't
// reckon says "not enough data", muted, with why in its tooltip (#2045),
// one it gives no reason for says nothing, and one with no API price says
// no cost. Use of the account elsewhere that the server left out, or that
// left too little to go by, is said on the line and in its tooltip.
const assert = require("node:assert/strict");
const fs = require("node:fs/promises");
const path = require("node:path");
const { test } = require("node:test");
const { chromium, webkit } = require("playwright");

const assets = path.resolve(__dirname, "../assets");
const soon = (h) => new Date(Date.now() + h * 3600e3).toISOString();
const holds = (tokens, cost, used, priced = true) => ({ tokens, cost, priced, used, since: new Date().toISOString(), routed: { calls: 41, tokens: Math.round(tokens * used / 100), cacheRead: 52345678, cost: cost * used / 100 } });
const quotas = [
  { provider: "claude", name: "Claude Code", icon: "claude-color", plan: "max", user: "dee@example.com", windows: [
    { name: "5 hours", used: 20, resetsAt: soon(2), holds: holds(12345678, 85.4321, 20) },
    { name: "7 days", used: 40, resetsAt: soon(70), holds: holds(234567890, 1234.5, 40) },
    { name: "7 days · Fable", used: 3, resetsAt: soon(70), holdsWhy: "low" },
    { name: "7 days · Sonnet", used: 30, resetsAt: soon(70), holdsWhy: "credits" },
    { name: "7 days · Haiku", used: 30, resetsAt: soon(70), holdsWhy: "some reason this GUI doesn't know" },
  ] },
  { provider: "kiro", name: "Kiro", icon: "kiro-color", plan: "Pro", user: "kay@example.com", windows: [
    { name: "Weekly", used: 25, holds: holds(40000, 0, 25, false) },
    { name: "Credits", used: 30, holdsWhy: "clock" },
  ] },
];
function serve(lang, cards = quotas) {
  const settings = { lang, theme: "light", currency: "usd", chineseUnits: lang.startsWith("zh") };
  const state = { agents: [], profiles: [], settings };
  return async (r) => {
    const url = new URL(r.request().url());
    const json = (data) => r.fulfill({ json: data });
    if (url.pathname === "/boot.js") return r.fulfill({ contentType: "text/javascript", body: `window.bootPrefs = {lang:"${lang}",theme:"light",web:true};` });
    if (url.pathname === "/wails/runtime.js") return r.fulfill({ contentType: "text/javascript", body: "export const Window = {};" });
    if (url.pathname === "/api/state") return json(state);
    if (url.pathname === "/api/settings") return json(settings);
    if (url.pathname === "/api/gateway/trace") return url.searchParams.get("wait") ? new Promise(() => {}) : json({ mine: true, now: new Date().toISOString(), seq: 0, totals: {}, routes: [] });
    if (url.pathname === "/api/gateway/history") return json({ cut: false, days: [], routes: [] });
    if (url.pathname === "/api/groups") return json({ models: [], groups: [], pools: [] });
    if (url.pathname === "/api/providers") return json({ providers: [], presets: [], excluded: [], gateway: { running: true, window: true, url: "http://127.0.0.1:3999" } });
    if (url.pathname === "/api/usage/quotas") return json(cards);
    if (url.pathname === "/api/plugins") return json({ plugins: [] });
    if (url.pathname.startsWith("/api/")) return json({});
    const file = path.join(assets, url.pathname === "/" ? "index.html" : url.pathname);
    const contentType = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".svg": "image/svg+xml", ".png": "image/png" }[path.extname(file)];
    try { await r.fulfill({ body: await fs.readFile(file), contentType }); } catch { await r.fulfill({ status: 404, body: "" }); }
  };
}

const want = {
  en: { line: "Whole ≈ 12M tokens", low: "reads low", none: "Whole: not enough data", under: "Under 5%", credits: "credits", clock: "reset time" },
  zh: { line: "整窗 ≈ 1234.6 万 tokens", low: "偏低", none: "整窗：数据不足", under: "不到 5%", credits: "积分", clock: "重置时间" },
  "zh-TW": { line: "整窗 ≈ 1234.6 萬 tokens", low: "偏低", none: "整窗：資料不足", under: "不到 5%", credits: "積分", clock: "重置時間" },
  ja: { line: "枠全体 ≈ 12M トークン", low: "低め", none: "枠全体：データ不足", under: "5% 未満", credits: "クレジット", clock: "リセット時刻" },
  de: { line: "Gesamt ≈ 12M Tokens", low: "zu niedrig", none: "Gesamt: zu wenig Daten", under: "Weniger als 5 %", credits: "Guthaben", clock: "Rücksetzzeit" },
};

for (const [name, engine] of [["webkit", webkit], ["chromium", chromium]]) {
  test(`${name}: a window's whole, or not enough data and why, under its reset, whole at 360 to 1100px in every language`, async () => {
    const browser = await engine.launch();
    try {
      for (const lang of Object.keys(want)) {
        for (const width of [360, 420, 440, 1000, 1100]) {
          const page = await (await browser.newContext({ viewport: { width, height: 900 }, reducedMotion: "reduce" })).newPage();
          page.setDefaultTimeout(5000);
          page.setDefaultNavigationTimeout(60000);
          await page.route("**/*", serve(lang));
          await page.goto("http://magpie.test/?view=usage");
          await page.locator(".subscription-card .quota-holds").nth(2).waitFor();
          const got = await page.evaluate(() => {
            const lines = [...document.querySelectorAll(".quota-holds")];
            return {
              count: document.querySelectorAll(".quota").length,
              lines: lines.map((l) => {
                const card = l.closest(".subscription-card").getBoundingClientRect(), b = l.getBoundingClientRect();
                return {
                  text: l.textContent, title: l.title,
                  window: l.closest(".quota").querySelector(".quota-labels > span").textContent,
                  inReset: !!l.closest(".quota-reset"),
                  cut: [...l.children].some((s) => s.scrollWidth > s.clientWidth + 1 || s.getBoundingClientRect().right > card.right + 1),
                  inCard: b.left >= card.left - 1 && b.right <= card.right + 1,
                };
              }),
              unknown: [...document.querySelectorAll(".quota-holds-why")].map((l) => {
                const card = l.closest(".subscription-card").getBoundingClientRect(), b = l.getBoundingClientRect(), cs = getComputedStyle(l);
                return {
                  text: l.textContent, title: l.title, window: l.closest(".quota").querySelector(".quota-labels > span").textContent,
                  inReset: !!l.closest(".quota-reset"), cut: l.scrollWidth > l.clientWidth + 1, inCard: b.left >= card.left - 1 && b.right <= card.right + 1,
                  muted: Number(cs.opacity) < 1 && cs.color === getComputedStyle(l.closest(".quota-reset")).color,
                };
              }),
              pageScroll: document.documentElement.scrollWidth > document.documentElement.clientWidth + 1,
            };
          });
          const at = `${lang} ${width}px`;
          assert.equal(got.count, 7, at);
          assert.equal(got.lines.length, 3, `${at}: only the windows reckoned tell a whole: ${JSON.stringify(got.lines)}`);
          // the ones not reckoned say so, and why; one with a reason this
          // GUI doesn't know says nothing
          assert.deepEqual(got.unknown.map((l) => l.text), [want[lang].none, want[lang].none, want[lang].none], `${at}: ${JSON.stringify(got.unknown)}`);
          const [fable, sonnet, credits] = got.unknown;
          assert.ok(fable.title.includes(want[lang].under), `${at}: ${fable.title}`);
          assert.ok(sonnet.title.includes(want[lang].credits), `${at}: ${sonnet.title}`);
          assert.ok(credits.title.includes(want[lang].clock), `${at}: ${credits.title}`);
          for (const l of got.unknown) {
            assert.ok(l.inReset && !l.cut && l.inCard && l.muted, `${at}: ${JSON.stringify(l)}`);
            assert.equal(l.title.split("\n").length, 2, at);
          }
          // the rings list a pool's 7-day window first, its 5-hour one inside
          const [week, five, kiro] = got.lines;
          assert.equal(five.text, want[lang].line + " · ≈ $85.43", at);
          assert.match(week.text, /≈ \$1235$/, at);
          assert.doesNotMatch(kiro.text, /\$/, `${at}: no API price, no cost`);
          for (const l of got.lines) {
            assert.ok(l.inReset, `${at}: ${l.text} isn't on the reset's line`);
            assert.ok(!l.cut && l.inCard, `${at}: "${l.text}" is cut or past its card`);
            assert.ok(l.title.includes(want[lang].low), `${at}: the tooltip doesn't say it reads low: ${l.title}`);
            assert.ok(l.title.includes("41") && l.title.split("\n").length === 4, `${at}: ${l.title}`);
          }
          assert.ok(five.title.includes("$85.43") && five.title.includes("20%"), at);
          assert.ok(!kiro.title.includes("$"), at);
          assert.equal(got.pageScroll, false, `${at}: the page scrolls sideways`);
          // a click on it moves nothing
          const before = await page.evaluate(() => [scrollY, document.querySelector("#view-usage")?.scrollTop]);
          await page.locator(".quota-holds").first().click();
          await page.waitForTimeout(100);
          assert.deepEqual(await page.evaluate(() => [scrollY, document.querySelector("#view-usage")?.scrollTop]), before, at);
          await page.close();
        }
      }
    } finally { await browser.close(); }
  });
}

// an account used elsewhere too: 70 of its 100 points left out, 20 of 50
// that may be more, and a window with too little of its own to go by, which
// says so beside what was routed
const shared = [{ provider: "codex", name: "Codex", icon: "openai", plan: "plus", user: "sam@example.com", windows: [
  { name: "7 days", used: 100, resetsAt: soon(70), routed: { calls: 41, tokens: 3e6, cost: 225, priced: true }, holds: { ...holds(1e7, 750, 30), used: 100, outside: 70 } },
  { name: "5 hours", used: 50, resetsAt: soon(2), holds: { ...holds(1e6, 75, 30), used: 50, outside: 20, low: true } },
  { name: "7 days · Mini", used: 60, resetsAt: soon(70), routed: { calls: 2, tokens: 1000, cost: 1, priced: true }, holdsWhy: "outside" },
] }];
const elsewhere = {
  en: { out: "use elsewhere left out", low: "use elsewhere left out, may read low", none: "Whole: also used elsewhere, not enough data", still: "still reads low", larger: "may be larger" },
  zh: { out: "已排除别处用量", low: "已排除别处用量，可能偏低", none: "整窗：账号还在别处使用，数据不足", still: "仍会偏低", larger: "可能比这个数大" },
  "zh-TW": { out: "已排除別處用量", low: "已排除別處用量，可能偏低", none: "整窗：帳號還在別處使用，資料不足", still: "仍會偏低", larger: "可能比這個數大" },
  ja: { out: "他での使用を除外", low: "他での使用を除外、低めの可能性", none: "枠全体：他でも使用中、データ不足", still: "低めに出ます", larger: "大きいかもしれません" },
  de: { out: "ohne Nutzung anderswo", low: "ohne Nutzung anderswo, evtl. zu niedrig", none: "Gesamt: auch anderswo genutzt, zu wenig Daten", still: "zu niedrig aus", larger: "dann größer" },
};
for (const [name, engine] of [["webkit", webkit], ["chromium", chromium]]) {
  test(`${name}: a window used elsewhere too says so, whole at 360 and 1100px in every language`, async () => {
    const browser = await engine.launch();
    try {
      for (const lang of Object.keys(elsewhere)) {
        for (const width of [360, 1100]) {
          const page = await (await browser.newContext({ viewport: { width, height: 900 }, reducedMotion: "reduce" })).newPage();
          page.setDefaultTimeout(5000);
          page.setDefaultNavigationTimeout(60000);
          await page.route("**/*", serve(lang, shared));
          await page.goto("http://magpie.test/?view=usage");
          await page.locator(".subscription-card .quota-holds-why").waitFor();
          const got = await page.evaluate(() => [...document.querySelectorAll(".quota-holds, .quota-holds-why")].map((l) => {
            const card = l.closest(".subscription-card").getBoundingClientRect(), b = l.getBoundingClientRect();
            return { text: l.textContent, title: l.title, cut: l.scrollWidth > l.clientWidth + 1 || b.right > card.right + 1 };
          }));
          const at = `${lang} ${width}px: ${JSON.stringify(got)}`, want = elsewhere[lang];
          assert.equal(got.length, 3, at);
          assert.ok(got.every((l) => !l.cut), at);
          const line = (text) => got.find((l) => l.text.endsWith(text));
          const out = line(want.out), low = line(want.low), none = line(want.none);
          assert.ok(out && low && none, at);
          assert.ok(out.title.includes("30") && out.title.includes(want.still) && out.title.split("\n").length === 5, at);
          assert.ok(low.title.includes("60") && low.title.includes(want.larger), at);
          assert.equal(none.title.split("\n").length, 2, at);
          await page.close();
        }
      }
    } finally { await browser.close(); }
  });
}
