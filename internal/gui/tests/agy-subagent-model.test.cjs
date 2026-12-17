// Run with Node's test runner and Playwright on the module path; see README.md.
// Antigravity CLI's "subagent model" is the square Codex's and Claude
// Desktop's is: its tooltip and the picker's Default row are translated and
// name agy's lead, and a pick posts magpie's model id to agy's field.
const assert = require("node:assert/strict");
const fs = require("node:fs/promises");
const path = require("node:path");
const { test } = require("node:test");
const { chromium, webkit } = require("playwright");

const assets = path.resolve(__dirname, "../assets");
const models = ["m1", "m2"].map((m) => ({ value: "fake/" + m, label: m.toUpperCase(), ref: "fake/" + m, group: "Fake" }));
const words = {
  en: { unset: "subagent model: the model the lead asks for", def: "Default", note: "each subagent on the model Antigravity CLI's lead asks for", set: "subagent model: M2" },
  zh: { unset: "子代理模型：主代理请求的模型", def: "默认", note: "每个子代理都用 Antigravity CLI 主代理请求的模型", set: "子代理模型：M2" },
  "zh-TW": { unset: "子代理模型：主代理請求的模型", def: "預設", note: "每個子代理都用 Antigravity CLI 主代理請求的模型", set: "子代理模型：M2" },
  ja: { unset: "サブエージェントのモデル：リードがリクエストしたモデル", def: "デフォルト", note: "各サブエージェントは Antigravity CLI のリードがリクエストしたモデルを使います", set: "サブエージェントのモデル：M2" },
  de: { unset: "Modell der Subagenten: das Modell, das der Haupt-Agent anfordert", def: "Standard", note: "jeder Subagent auf dem Modell, das der Haupt-Agent von Antigravity CLI anfordert", set: "Modell der Subagenten: M2" },
};

function serve(lang, sets) {
  let picked = "";
  const st = () => ({
    agents: [{
      id: "agy", name: "Antigravity CLI", icon: "antigravity-color", path: "/home/u/.gemini/antigravity-cli/settings.json", wired: true,
      fields: [
        { key: "model", label: "model", value: "magpie/fake/m1", options: [{ value: "magpie/fake/m1", label: "M1", ref: "fake/m1" }] },
        { key: "subagent", label: "subagent model", value: picked, options: models },
      ],
    }],
    profiles: [], settings: { lang, theme: "light", guideHidden: true },
  });
  return async (route) => {
    const req = route.request(), url = new URL(req.url());
    if (url.pathname === "/boot.js") return route.fulfill({ contentType: "text/javascript", body: `window.bootPrefs = {lang:"${lang}",theme:"light",web:true};` });
    if (url.pathname === "/wails/runtime.js") return route.fulfill({ contentType: "text/javascript", body: "export const Window = {};" });
    if (url.pathname === "/api/state") return route.fulfill({ json: st() });
    if (url.pathname === "/api/set") {
      const b = req.postDataJSON();
      sets.push(b);
      if (b.field === "subagent") picked = b.value;
      return route.fulfill({ json: st() });
    }
    if (url.pathname === "/api/plugins") return route.fulfill({ json: { plugins: [] } });
    if (url.pathname === "/api/usage/quotas") return route.fulfill({ json: [] });
    if (url.pathname === "/api/groups") return route.fulfill({ json: { groups: [] } });
    if (url.pathname === "/api/providers") return route.fulfill({ json: { providers: [], gateway: { running: true } } });
    if (url.pathname.startsWith("/api/")) return route.fulfill({ json: {} });
    const file = path.join(assets, url.pathname === "/" ? "index.html" : url.pathname);
    const contentType = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".svg": "image/svg+xml", ".png": "image/png" }[path.extname(file)];
    await route.fulfill({ body: await fs.readFile(file), contentType });
  };
}

const row = `.row.agent[data-id="agy"]`;
for (const engine of (process.env.BROWSER ? [process.env.BROWSER] : ["chromium", "webkit"])) {
  for (const [lang, w] of Object.entries(words)) {
    test(`${engine} ${lang}: Antigravity CLI's subagents have a model`, async (t) => {
      const browser = await (engine === "webkit" ? webkit.launch() : chromium.launch({ channel: "chromium" }));
      t.after(() => browser.close());
      const page = await browser.newPage({ viewport: { width: 420, height: 700 } });
      page.setDefaultTimeout(5000);
      page.setDefaultNavigationTimeout(60000);
      const errors = [], sets = [];
      page.on("pageerror", (e) => errors.push(e.message));
      await page.route("**/*", serve(lang, sets));
      await page.goto("http://magpie.test/");
      await page.locator(`${row} .ag-link`).click();

      const square = page.locator(`${row} .ag-exp .field.extra[data-key="subagent"]`);
      await square.waitFor();
      assert.equal(await page.locator(`${row} .field[data-key="subagent"]`).count(), 1, "the field is drawn once, as the square");
      assert.equal(await square.getAttribute("title"), w.unset);
      const box = await square.boundingBox();
      assert(box.x >= 0 && box.x + box.width <= 420, JSON.stringify(box));

      await square.click();
      const first = page.locator("#pop:not([hidden]) #list li").first();
      await first.waitFor();
      assert.deepEqual(await first.evaluate((e) => [e.querySelector(".v")?.textContent, e.querySelector(".n")?.textContent]), [w.def, w.note]);
      const wrote = page.waitForResponse((r) => new URL(r.url()).pathname === "/api/set");
      await page.locator("#pop #list li", { hasText: "M2" }).first().click();
      await wrote;
      await page.locator(`${row} .field.extra.set[data-key="subagent"]`).waitFor();
      assert.deepEqual(sets, [{ agent: "agy", field: "subagent", value: "fake/m2" }]);
      assert.equal(await square.getAttribute("title"), w.set);
      assert.deepEqual(errors, []);
    });
  }
}
