// Run with Node's test runner and Playwright on the module path; see README.md.
// Regression for #10218: toggling another routing group must not close an open
// group editor or wipe unsaved draft edits (including uncommitted pattern text).
const assert = require("node:assert/strict");
const fs = require("node:fs/promises");
const path = require("node:path");
const { test } = require("node:test");
const { chromium, webkit } = require("playwright");

const assets = path.resolve(__dirname, process.env.MAGPIE_ASSETS || "../assets");
const LOGO = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><rect width="64" height="64" rx="14" fill="#111"/></svg>';
const MIME = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".svg": "image/svg+xml" };
const engines = { chromium, webkit };

function launchOpts(name) {
  return name === "chromium" ? { channel: process.env.PW_CHANNEL || "chromium" } : {};
}

for (const [name, launcher] of Object.entries(engines)) {
  if (process.env.BROWSER && process.env.BROWSER !== name) continue;
  test(`toggling another routing group preserves open editor draft and pending pattern (${name})`, async () => {
    const browser = await launcher.launch(launchOpts(name));
    try {
      const page = await browser.newPage({ viewport: { width: 1100, height: 1200 } });
      const models = [{ id: "openai/gpt-5", name: "GPT-5", provider: "openai", providerName: "OpenAI", ready: true }];
      const gList = [
        { id: "g2", name: "Group Beta", strategy: "order", members: ["openai/gpt-5"], rules: [] },
        { id: "g1", name: "Group Alpha", strategy: "order", members: ["openai/gpt-5"], rules: [] },
      ];
      const saved = [];
      const settings = { lang: "en", theme: "light", tray: "panel", currency: "usd", window: true };
      await page.route("**/*", async (route) => {
        const url = new URL(route.request().url());
        const p = url.pathname;
        if (p === "/boot.js") return route.fulfill({ contentType: "text/javascript", body: 'window.bootPrefs = {lang:"en",theme:"light",web:false};' });
        if (p.startsWith("/api/icons/")) return route.fulfill({ contentType: "image/svg+xml", body: LOGO });
        if (p === "/wails/runtime.js") return route.fulfill({ contentType: "text/javascript", body: "export const Window = {};" });
        if (p === "/api/state") return route.fulfill({ json: { agents: [], profiles: [], settings } });
        if (p === "/api/settings") return route.fulfill({ json: settings });
        if (p === "/api/providers") return route.fulfill({ json: { providers: [], presets: [], excluded: [], gateway: { running: true, window: true, url: "http://127.0.0.1:3999", calls: [] }, plugins: [] } });
        if (p === "/api/groups") return route.fulfill({ json: { groups: gList, pools: [], models } });
        if (p === "/api/groups/switch") {
          const body = JSON.parse(route.request().postData() || "{}");
          for (const g of gList) if (g.id === body.id) g.disabled = !body.on;
          return route.fulfill({ json: { groups: gList, pools: [], models } });
        }
        if (p === "/api/groups/save") {
          saved.push(JSON.parse(route.request().postData() || "{}"));
          return route.fulfill({ json: { groups: gList, pools: [], models } });
        }
        if (p.startsWith("/api/")) return route.fulfill({ json: {} });
        if (url.hostname !== "magpie.test") return route.fulfill({ status: 404, body: "" });
        const file = path.join(assets, p === "/" ? "index.html" : p);
        try { return await route.fulfill({ body: await fs.readFile(file), contentType: MIME[path.extname(file)] }); } catch { return route.fulfill({ status: 404, body: "" }); }
      });

      await page.goto("http://magpie.test/");
      await page.locator('#nav button[data-view="groups"]').click();
      await page.locator('.rt-group[data-id="g1"]').click();
      await page.locator(".rt-gedit input").first().fill("Group Alpha Draft");
      // Type an uncommitted pattern before toggling Group Beta.
      const det = page.locator(".rt-gedit details").first();
      if (await det.count()) await det.locator("summary").click();
      const patIn = page.locator(".rt-gedit .rt-patadd input");
      await patIn.fill("openai/*");
      await page.locator('.rt-group[data-id="g2"] [role="switch"]').click();
      await page.waitForTimeout(150);

      assert.equal(await page.locator(".rt-gedit").count(), 1, "open group editor must remain open");
      assert.equal(await page.locator(".rt-gedit input").first().inputValue(), "Group Alpha Draft");
      if ((await det.count()) && !(await det.evaluate((d) => d.open))) await det.locator("summary").click();
      assert.equal(await page.locator(".rt-gedit .rt-patadd input").inputValue(), "openai/*",
        "uncommitted pattern text must survive redraw");
      await page.locator(".rt-gedit .rt-patadd button").click();
      await page.locator(".rt-gedit button.primary", { hasText: "Save" }).click();
      await page.waitForTimeout(150);
      assert.equal(saved.length, 1);
      assert.equal(saved[0].name, "Group Alpha Draft");
      assert.deepEqual(saved[0].match, ["openai/*"]);
    } finally {
      await browser.close();
    }
  });

  test(`toggling another group preserves Levels mode and header collapse guards uncommitted pattern (${name})`, async () => {
    const browser = await launcher.launch(launchOpts(name));
    try {
      const page = await browser.newPage({ viewport: { width: 1100, height: 1200 } });
      const models = [{ id: "openai/gpt-5", name: "GPT-5", provider: "openai", providerName: "OpenAI", ready: true }];
      const gList = [
        { id: "g2", name: "Group Beta", strategy: "order", members: ["openai/gpt-5"], rules: [] },
        { id: "g1", name: "Group Alpha", strategy: "order", members: ["openai/gpt-5"], levels: ["high"], rules: [] },
      ];
      const saved = [];
      const settings = { lang: "en", theme: "light", tray: "panel", currency: "usd", window: true };
      await page.route("**/*", async (route) => {
        const url = new URL(route.request().url());
        const p = url.pathname;
        if (p === "/boot.js") return route.fulfill({ contentType: "text/javascript", body: 'window.bootPrefs = {lang:"en",theme:"light",web:false};' });
        if (p.startsWith("/api/icons/")) return route.fulfill({ contentType: "image/svg+xml", body: LOGO });
        if (p === "/wails/runtime.js") return route.fulfill({ contentType: "text/javascript", body: "export const Window = {};" });
        if (p === "/api/state") return route.fulfill({ json: { agents: [], profiles: [], settings } });
        if (p === "/api/settings") return route.fulfill({ json: settings });
        if (p === "/api/providers") return route.fulfill({ json: { providers: [], presets: [], excluded: [], gateway: { running: true, window: true, url: "http://127.0.0.1:3999", calls: [] }, plugins: [] } });
        if (p === "/api/groups") return route.fulfill({ json: { groups: gList, pools: [], models } });
        if (p === "/api/groups/switch") {
          const body = JSON.parse(route.request().postData() || "{}");
          for (const g of gList) if (g.id === body.id) g.disabled = !body.on;
          return route.fulfill({ json: { groups: gList, pools: [], models } });
        }
        if (p === "/api/groups/save") {
          saved.push(JSON.parse(route.request().postData() || "{}"));
          return route.fulfill({ json: { groups: gList, pools: [], models } });
        }
        if (p.startsWith("/api/")) return route.fulfill({ json: {} });
        if (url.hostname !== "magpie.test") return route.fulfill({ status: 404, body: "" });
        const file = path.join(assets, p === "/" ? "index.html" : p);
        try { return await route.fulfill({ body: await fs.readFile(file), contentType: MIME[path.extname(file)] }); } catch { return route.fulfill({ status: 404, body: "" }); }
      });

      await page.goto("http://magpie.test/");
      await page.locator('#nav button[data-view="groups"]').click();
      await page.locator('.rt-group[data-id="g1"]').click();

      // Switch Levels from Named to "Its models' shared" then toggle Group Beta.
      const sharedBtn = page.locator(".rt-gedit button", { hasText: "Its models' shared" });
      await sharedBtn.click();
      await page.locator('.rt-group[data-id="g2"] [role="switch"]').click();
      await page.waitForTimeout(150);

      assert.equal(await page.locator(".rt-gedit .rt-levels").isHidden(), true, "Levels mode must stay Shared after another group toggles");

      // Header collapse must refuse to close when dirty (Levels switched) and keep editor open.
      await page.locator(".rt-gedit .folds").click();
      await page.waitForTimeout(100);
      assert.equal(await page.locator(".rt-gedit").count(), 1, "dirty editor must stay open when header fold is clicked");

      await page.locator(".rt-gedit button.primary", { hasText: "Save" }).click();
      await page.waitForTimeout(150);
      assert.equal(saved.length, 1);
      assert.deepEqual(saved[0].levels, [], "saving Shared mode after another group toggled must send empty levels");

      // Re-open g2 (Shared): Shared -> Named -> Shared must not be dirty on header fold,
      // while typing only an uncommitted pattern must prevent header fold.
      await page.locator('.rt-group[data-id="g2"]').click();
      await page.locator(".rt-gedit button", { hasText: "Named" }).click();
      await page.locator(".rt-gedit button", { hasText: "Its models' shared" }).click();
      await page.locator(".rt-gedit .folds").click();
      await page.waitForTimeout(100);
      assert.equal(await page.locator(".rt-gedit").count(), 0, "Shared -> Named -> Shared must fold cleanly without false dirty state");

      await page.locator('.rt-group[data-id="g2"]').click();
      const det2 = page.locator(".rt-gedit details").first();
      if (await det2.count()) await det2.locator("summary").click();
      await page.locator(".rt-gedit .rt-patadd input").fill("openai/*");
      await page.locator(".rt-gedit .folds").click();
      await page.waitForTimeout(100);
      assert.equal(await page.locator(".rt-gedit").count(), 1, "uncommitted pattern alone must prevent header fold");
    } finally {
      await browser.close();
    }
  });

  test(`concurrent quick pick save rebases unedited fields of newly opened editor (${name})`, async () => {
    const browser = await launcher.launch(launchOpts(name));
    try {
      const page = await browser.newPage({ viewport: { width: 1100, height: 1200 } });
      const models = [
        { id: "openai/gpt-a", name: "GPT-A", provider: "openai", providerName: "OpenAI", ready: true },
        { id: "openai/gpt-b", name: "GPT-B", provider: "openai", providerName: "OpenAI", ready: true },
        { id: "openai/gpt-c", name: "GPT-C", provider: "openai", providerName: "OpenAI", ready: true },
      ];
      let gList = [
        { id: "g1", name: "Manual Group", routing: "manual", pick: "openai/gpt-a", members: ["openai/gpt-a", "openai/gpt-b", "openai/gpt-c"], rules: [] },
      ];
      const saved = [];
      let releaseFirstSave;
      const firstSaveGate = new Promise((r) => { releaseFirstSave = r; });
      const settings = { lang: "en", theme: "light", tray: "panel", currency: "usd", window: true };
      await page.route("**/*", async (route) => {
        const url = new URL(route.request().url());
        const p = url.pathname;
        if (p === "/boot.js") return route.fulfill({ contentType: "text/javascript", body: 'window.bootPrefs = {lang:"en",theme:"light",web:false};' });
        if (p.startsWith("/api/icons/")) return route.fulfill({ contentType: "image/svg+xml", body: LOGO });
        if (p === "/wails/runtime.js") return route.fulfill({ contentType: "text/javascript", body: "export const Window = {};" });
        if (p === "/api/state") return route.fulfill({ json: { agents: [], profiles: [], settings } });
        if (p === "/api/settings") return route.fulfill({ json: settings });
        if (p === "/api/providers") return route.fulfill({ json: { providers: [], presets: [], excluded: [], gateway: { running: true, window: true, url: "http://127.0.0.1:3999", calls: [] }, plugins: [] } });
        if (p === "/api/groups") return route.fulfill({ json: { groups: gList, pools: [], models } });
        if (p === "/api/groups/save") {
          const body = JSON.parse(route.request().postData() || "{}");
          saved.push(body);
          if (saved.length === 1) await firstSaveGate;
          gList = gList.map((g) => g.id === body.id ? { ...g, name: body.name ?? g.name, pick: body.pick ?? g.pick, routing: body.routing ?? g.routing } : g);
          return route.fulfill({ json: { groups: gList, pools: [], models } });
        }
        if (p.startsWith("/api/")) return route.fulfill({ json: {} });
        if (url.hostname !== "magpie.test") return route.fulfill({ status: 404, body: "" });
        const file = path.join(assets, p === "/" ? "index.html" : p);
        try { return await route.fulfill({ body: await fs.readFile(file), contentType: MIME[path.extname(file)] }); } catch { return route.fulfill({ status: 404, body: "" }); }
      });

      await page.goto("http://magpie.test/");
      await page.locator('#nav button[data-view="groups"]').click();
      // Start quick-pick to GPT-B (stays in flight until releaseFirstSave),
      // then immediately click GPT-C before B completes.
      await page.locator('.rt-group[data-id="g1"] .rt-picks button.rt-pick[data-member="openai/gpt-b"]').click();
      await page.locator('.rt-group[data-id="g1"] .rt-picks button.rt-pick[data-member="openai/gpt-c"]').click();
      await page.waitForTimeout(80);
      assert.equal(saved.length, 1, "second quick pick must queue behind first in-flight save");
      // Before either quick-pick finishes, open the editor, rename the group, AND click Save immediately.
      await page.locator('.rt-group[data-id="g1"]').click();
      await page.locator(".rt-gedit input").first().fill("Manual Group Renamed");
      await page.locator(".rt-gedit button.primary", { hasText: "Save" }).click();
      await page.waitForTimeout(100);
      assert.equal(saved.length, 1, "editor save must wait for queued quick picks before sending");
      // Release B: C must run second, then editor save runs third with rebased pick=GPT-C.
      releaseFirstSave();
      await page.waitForTimeout(250);
      assert.equal(saved.length, 3, "B, C, and editor save must execute strictly in order");
      assert.equal(saved[0].pick, "openai/gpt-b");
      assert.equal(saved[1].pick, "openai/gpt-c");
      assert.equal(saved[2].name, "Manual Group Renamed");
      assert.equal(saved[2].pick, "openai/gpt-c", "saving renamed editor before chained quick picks finish must preserve the latest picked model");
    } finally {
      await browser.close();
    }
  });
}
