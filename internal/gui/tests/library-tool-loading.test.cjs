// Run with Node's test runner and Playwright on the module path; see README.md.
// Library → RTK and context-mode read their own state after the library's.
// Until it comes the tab shows its card and agents in outline, as the other
// tabs do, not one bare bar; a first read that fails says why, with Check
// again. API faked; MAGPIE_ASSETS selects older assets, ARTIFACT_DIR keeps
// screenshots.
const assert = require("node:assert/strict");
const fs = require("node:fs/promises");
const path = require("node:path");
const { test } = require("node:test");
const { chromium, webkit } = require("playwright");
const assets = process.env.MAGPIE_ASSETS || path.resolve(__dirname, "../assets");
const HOME = "C:/Users/x";
const ready = {
  rtk: { path: `${HOME}/.local/bin/rtk.exe`, version: "0.51.0", url: "https://www.rtk-ai.app", agents: [{ id: "codex", name: "Codex", icon: "", on: true }], gain: { commands: 42, input: 9000, saved: 8000, pct: 88.9 } },
  ctxmode: { node: "24.0.0", nodeOK: true, nodeMin: "22", agents: [{ id: "codex", name: "Codex", icon: "", on: true }] },
};
const lib = { dir: `${HOME}/l`, backups: `${HOME}/b`, home: HOME, agents: [{ id: "codex", name: "Codex", icon: "", skills: `${HOME}/s`, mcp: `${HOME}/m.json` }],
  instructions: { agents: [], sets: [] }, foundServers: [], projects: [], foundSkills: [], skills: [], servers: [] };

for (const engine of (process.env.BROWSER ? [process.env.BROWSER] : ["chromium", "webkit"])) {
  for (const [tab, theme] of [["rtk", "light"], ["rtk", "dark"], ["ctxmode", "light"]]) test(`${engine} ${tab} ${theme}: the tab loads in outline, and a failed read can be asked again`, async (t) => {
    const b = await (engine === "webkit" ? webkit.launch() : chromium.launch({ channel: "chromium" }));
    t.after(() => b.close());
    const p = await b.newPage({ viewport: { width: 980, height: 800 } });
    p.setDefaultTimeout(8000);
    const errors = []; p.on("pageerror", (e) => errors.push(e.message));
    const waiting = [];
    await p.addInitScript((tab) => localStorage.setItem("magpie.libTab", tab), tab);
    await p.route("**/*", async (route) => {
      const { pathname: at } = new URL(route.request().url()), json = (data) => route.fulfill({ json: data });
      if (at === "/boot.js") return route.fulfill({ contentType: "text/javascript", body: `window.bootPrefs={lang:"zh",theme:"${theme}",web:true};` });
      if (at === "/wails/runtime.js") return route.fulfill({ contentType: "text/javascript", body: "export const Window = {};" });
      if (at === "/api/state") return json({ agents: [], profiles: [], settings: { lang: "zh", theme } });
      if (at === "/api/plugins") return json({ plugins: [] });
      if (at === "/api/library") return json(lib);
      if (at === "/api/library/" + tab) return waiting.push(route);
      if (at === "/api/usage/quotas") return json([]);
      if (at === "/api/groups") return json({ groups: [] });
      if (at === "/api/providers") return json({ providers: [], gateway: { running: true } });
      if (at.startsWith("/api/")) return json({});
      try {
        const file = path.join(assets, at === "/" ? "index.html" : at);
        await route.fulfill({ body: await fs.readFile(file), contentType: { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".svg": "image/svg+xml", ".png": "image/png" }[path.extname(file)] });
      } catch { await route.fulfill({ status: 404, body: "" }); }
    });
    const asked = async () => { while (!waiting.length) await p.waitForTimeout(20); return waiting.shift(); };
    await p.goto("http://magpie.test/?view=library");
    const first = await asked();
    await p.waitForTimeout(400);
    if (process.env.ARTIFACT_DIR) {
      await fs.mkdir(process.env.ARTIFACT_DIR, { recursive: true });
      await p.screenshot({ path: path.join(process.env.ARTIFACT_DIR, `lib-${tab}-${theme}-${engine}.png`) });
    }
    const skel = p.locator("#view-library .lib-body > .lib-skel");
    assert.equal(await skel.count(), 1, "the tab is in outline");
    assert.equal(await skel.locator(".lib-row").count(), tab === "rtk" ? 6 : 4, "its card and its agents");
    assert.equal(await p.locator("#view-library .lib-intro").count(), 1, "one intro");
    assert.notEqual(await skel.locator(".skeleton").first().evaluate((e) => getComputedStyle(e).animationName), "none", "the bars move");
    await first.fulfill({ status: 500, json: { error: "no state" } });
    const again = p.locator("#view-library .lib-empty button");
    await again.waitFor();
    assert.equal(await skel.count(), 0, "a failed read leaves no outline");
    await again.evaluate((e) => e.click());
    await (await asked()).fulfill({ json: ready[tab] });
    await p.locator("#view-library .lib-card").waitFor();
    assert.equal(await skel.count(), 0);
    assert.deepEqual(errors, []);
  });
}
