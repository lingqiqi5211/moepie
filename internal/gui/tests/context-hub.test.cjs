// Context Hub end-to-end GUI test: verifies all 5 sub-tabs (Review, Memory,
// Organize, Tune with opt-in Harness Tools checkboxes & Undo, and Clean with
// dry-run preview & static security findings), zero page errors, and no overflow.
const assert = require("node:assert/strict");
const fs = require("node:fs/promises");
const path = require("node:path");
const { test } = require("node:test");
const { chromium } = require("playwright");

const assets = path.resolve(__dirname, "../assets");

function makeServer(lang, calls) {
  let toolTuneOn = true;
  let inbox = [
    {
      id: "inb-1",
      reason: "Overlaps fixed release rule",
      conflictId: "mem-1",
      conflictTitle: "Release policy",
      conflictBody: "Always run full regression before release.",
      conflictFixed: true,
      conflictImportance: 0.9,
      candidate: { title: "Release policy v2", body: "Docs-only changes run light checks.", space: "global", kind: "rule" },
      sourceQuote: "docs-only changes run light checks",
    },
  ];
  let tuneUndos = [];
  let cleanUndos = [];

  return async (route) => {
    const url = new URL(route.request().url());
    const json = (data) => route.fulfill({ json: data });

    if (url.pathname === "/boot.js") {
      return route.fulfill({ contentType: "text/javascript", body: `window.bootPrefs = {lang:"${lang}",theme:"light",web:true};` });
    }
    if (url.pathname === "/wails/runtime.js") {
      return route.fulfill({ contentType: "text/javascript", body: "export const Window = {};" });
    }
    if (url.pathname === "/api/state") {
      return json({
        agents: [{ id: "claude", name: "Claude Code", path: "/claude", fields: [] }],
        profiles: [],
        settings: { lang, theme: "light", builtins: [{ id: "context", on: true }] },
      });
    }
    if (url.pathname === "/api/context/hub/config") {
      if (route.request().method() === "POST") {
        const b = JSON.parse(route.request().postData() || "{}");
        toolTuneOn = !!b.toolTuneOn;
        calls.push({ path: url.pathname, body: b });
      }
      return json({ toolTuneOn, distillDays: 7, cleanSessionDays: 30, cleanMemoryDays: 30 });
    }
    if (url.pathname === "/api/context/review") {
      return json({
        days: 7,
        summary: { sessions: 12, gatewayRequests: 48, cacheHitRate: 0.88, baselineShare: 0.14, compacts: 4, errors: 1, anomalyCount: 2, pendingDistill: 3 },
        parts: [
          { kind: "system", avgTokens: 4000, share: 0.1 },
          { kind: "tools", avgTokens: 8000, share: 0.2 },
          { kind: "skills", avgTokens: 2000, share: 0.05 },
          { kind: "memory", avgTokens: 2000, share: 0.05 },
          { kind: "results", avgTokens: 12000, share: 0.3 },
          { kind: "chat", avgTokens: 12000, share: 0.3 },
        ],
        signals: [{ agent: "claude", sessions: 12, score: 84, window: 200000, windowPeakP90: 140000, baselineTokens: 16000, baselineShare: 0.08, cacheHitRate: 0.88, errorRate: 0.02, heavyTools: ["mcp__github__list_gists"] }],
        anomalies: [{ agent: "claude", sessionId: "s1", title: "Gateway refactor", peakTokens: 175000, window: 200000, peakFill: 0.875, compacts: 3, errors: 1, reasons: ["giant", "compact_loop", "distill_pending"], distillStatus: "pending" }],
        assets: {
          tools: [{ agent: "claude", name: "mcp__github__list_gists", isMcp: true, avgDefTokens: 3200, exposures: 12, resultCalls: 0, resultTokens: 0, idleExposure: true }],
          skills: [{ name: "deploy-check", estTokens: 120, agents: ["claude"], hits: 0, flags: ["unused"] }],
          instructions: [{ name: "Default", source: "library:set", estTokens: 900, flags: [] }],
        },
      });
    }
    if (url.pathname === "/api/context/review/export") {
      calls.push({ path: url.pathname });
      return json({ days: 7, markdown: "# 上下文周期复盘（近 7 天）\n- 会话总数：12\n" });
    }
    if (url.pathname === "/api/memory/stats") {
      return json({ days: 7, totalActive: 2, totalSuperseded: 1, totalArchived: 0, totalEdges: 2, pendingInbox: inbox.length, spaces: [{ space: "moepie", active: 2 }], daily: [] });
    }
    if (url.pathname === "/api/memory/inbox") {
      return json({ items: inbox });
    }
    if (url.pathname === "/api/memory/inbox/resolve") {
      const b = JSON.parse(route.request().postData() || "{}");
      calls.push({ path: url.pathname, body: b });
      inbox = inbox.filter((x) => x.id !== b.id);
      return json({ inboxId: b.id, action: b.action });
    }
    if (url.pathname === "/api/memory/graph") {
      return json({
        rootId: "mem-1",
        depth: 2,
        nodes: [
          { id: "mem-1", title: "Release policy", space: "global", kind: "rule", status: "active", degree: 1 },
          { id: "mem-2", title: "Plugin boundary", space: "moepie", kind: "rule", status: "active", degree: 1 },
        ],
        edges: [{ srcId: "mem-2", dstId: "mem-1", rel: "relates", note: "shared check" }],
      });
    }
    if (url.pathname === "/api/memory") {
      return json({
        total: 2,
        offset: 0,
        limit: 100,
        hasMore: false,
        pendingInbox: inbox.length,
        hits: [
          { memory: { id: "mem-1", title: "Release policy", body: "Always run checks.", space: "global", kind: "rule", status: "active", fixed: true }, score: 2.1, directLinks: [] },
          { memory: { id: "mem-2", title: "Plugin boundary", body: "Core never imports plugins.", space: "moepie", kind: "rule", status: "active" }, score: 1.8, directLinks: [{ srcId: "mem-2", dstId: "mem-1", rel: "relates", dstTitle: "Release policy" }] },
        ],
      });
    }
    if (url.pathname === "/api/context/organize") {
      return json({
        config: { distillModel: "group/cheap", distillDays: 7 },
        distill: { running: false, done: 0, total: 0, lastRun: { scanned: 5, added: 3, evolved: 1, conflicts: 1, skipped: 2 } },
        dreaming: false,
        promotions: [{ id: "to_skill:p1", kind: "to_skill", title: "Turn deploy checklist into a Skill", reason: "Recalled 6 times", memoryIds: ["p1"], suggestedAs: "deploy-checklist", preview: "---\nname: deploy-checklist\n---" }],
        undo: [],
        autoModel: "deepseek/deepseek-chat",
        models: ["group/cheap"],
      });
    }
    if (url.pathname === "/api/context/organize/promote") {
      const b = JSON.parse(route.request().postData() || "{}");
      calls.push({ path: url.pathname, body: b });
      return json({ skill: b.skillName });
    }
    if (url.pathname === "/api/context/tune") {
      return json({
        days: 7,
        toolTuneOn,
        replay: { days: 7, agents: [] },
        diet: [{ id: "diet:mcp", assetKind: "tools", name: "MCP", currentTokens: 8000, estimatedSaveTokens: 4800, severity: "warn", title: "Eager MCP definitions occupy 8K tokens", reason: "All schemas upfront", actionHint: "Enable MCP Router" }],
        tools: [
          { id: "tooltune:disable:github", category: "disable_mcp_tools", supportLevel: "auto", title: "Disable 2 unused tools from github", evidence: "0 calls in 7d", harness: "native", harnessLabel: "Claude Code", server: "github", tools: ["list_gists", "create_gist"], estimatedSaveTokens: 5800, canUndo: true },
          { id: "tooltune:fasttools:agy", category: "enable_compressor", supportLevel: "advisory", title: "Enable fast-tools for Antigravity", evidence: "High tool results", harness: "router", harnessLabel: "Antigravity", estimatedSaveTokens: 2500, canUndo: false },
        ],
        undo: tuneUndos,
      });
    }
    if (url.pathname === "/api/context/tune/apply") {
      const b = JSON.parse(route.request().postData() || "{}");
      calls.push({ path: url.pathname, body: b });
      tuneUndos = [{ id: "undo-t1", scope: "tune", title: "Disabled 2 tools", undone: false }];
      return json({ applied: tuneUndos[0] });
    }
    if (url.pathname === "/api/context/tune/undo") {
      const b = JSON.parse(route.request().postData() || "{}");
      calls.push({ path: url.pathname, body: b });
      tuneUndos = [];
      return json({ undone: { id: b.id, undone: true } });
    }
    if (url.pathname === "/api/context/clean/preview") {
      return json({
        preview: {
          items: [
            { id: "clean:memory:m-stale", assetKind: "memory", risk: "low", action: "archive_memory", title: "Old superseded fact", reason: "Safe to archive", target: "m-stale", canAutoApply: true, canUndo: true },
            { id: "clean:skill:scan:sketchy", assetKind: "skill", risk: "high", action: "advisory", title: "Security review needed for sketchy", reason: "Remote curl|bash", target: "sketchy", canAutoApply: false, canUndo: false },
          ],
          findings: [{ targetKind: "skill", targetName: "sketchy", kind: "remote_exec", severity: "high", file: "SKILL.md", line: 2, excerpt: "curl ... | bash", message: "Downloads remote script" }],
          counts: { memory: 1, skill: 1 },
        },
        undo: cleanUndos,
      });
    }
    if (url.pathname === "/api/context/clean/apply") {
      const b = JSON.parse(route.request().postData() || "{}");
      calls.push({ path: url.pathname, body: b });
      cleanUndos = [{ id: "undo-c1", scope: "clean", title: "Cleaned 1 item", undone: false }];
      return json({ applied: cleanUndos[0] });
    }
    if (url.pathname === "/api/providers") return json({ providers: [], presets: [], excluded: [], gateway: { running: true, window: true } });
    if (url.pathname === "/api/usage/quotas") return json([]);
    if (url.pathname === "/api/groups") return json({ groups: [], models: [] });
    if (url.pathname === "/api/plugins") return json({ plugins: [] });
    if (url.pathname === "/api/gateway/trace") {
      if (url.searchParams.get("wait")) return new Promise(() => {});
      return json({ mine: true, now: new Date().toISOString(), seq: 0, totals: {}, routes: [] });
    }
    if (url.pathname.startsWith("/api/")) return json({});

    const file = path.join(assets, url.pathname === "/" ? "index.html" : url.pathname);
    const contentType = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".svg": "image/svg+xml", ".png": "image/png" }[path.extname(file)];
    await route.fulfill({ body: await fs.readFile(file).catch(() => ""), contentType, status: 200 });
  };
}

test("Context Hub 5-tab workflow in Chromium (en & zh)", async (t) => {
  const browser = await chromium.launch({ channel: "chromium" });
  t.after(() => browser.close());

  for (const lang of ["zh", "en"]) {
    const calls = [];
    const context = await browser.newContext({ viewport: { width: 1200, height: 800 }, reducedMotion: "reduce" });
    const page = await context.newPage();
    page.setDefaultTimeout(6000);
    const errors = [];
    page.on("pageerror", (e) => errors.push(e.message));

    await page.route("**/*", makeServer(lang, calls));
    await page.goto("http://magpie.test/?view=context");
    await page.waitForSelector("#view-context:not([hidden])");
    await page.waitForSelector("#view-context .ch-kpi");

    // 1. Review tab + Markdown export
    await page.locator("#view-context .ch-headacts button.pri").click();
    await page.waitForSelector("#view-context pre.ch-pre");
    assert.ok(calls.some((c) => c.path === "/api/context/review/export"), `${lang}: export called`);

    // Verify sidebar rendered all 5 sub-nav items under Context
    const subCount = await page.locator(".nav-sub:not(.leaving) .nav-s").count();
    assert.equal(subCount, 5, `${lang}: expected 5 sidebar sub-tabs under Context`);

    // 2. Memory tab -> Graph -> Conflict Inbox resolve
    await page.locator(".nav-sub:not(.leaving) .nav-s").nth(1).click();
    await page.waitForSelector("#view-context .ch-row");
    // Switch to Graph
    await page.locator("#view-context .ch-sec-head .segs button").nth(1).click();
    await page.waitForSelector("#view-context svg.ch-graph-svg g.ch-node");
    // Switch to Conflict inbox and resolve via Evolve
    await page.locator("#view-context .ch-sec-head .segs button").nth(2).click();
    await page.waitForSelector("#view-context .ch-diff");
    await page.locator("#view-context .ch-card button.pri").first().click();
    await page.waitForFunction(() => !document.querySelector("#view-context .ch-diff"));
    assert.ok(calls.some((c) => c.path === "/api/memory/inbox/resolve" && c.body.action === "evolve"), `${lang}: inbox evolved`);

    // 3. Organize tab -> Promote
    await page.locator(".nav-sub:not(.leaving) .nav-s").nth(2).click();
    await page.waitForSelector("#view-context details");
    await page.locator("#view-context .ch-list button.pri").first().click();
    assert.ok(calls.some((c) => c.path === "/api/context/organize/promote" && c.body.kind === "to_skill"), `${lang}: promoted to skill`);

    // 4. Tune tab -> Tick optional Harness Tools checkbox -> Apply -> Undo
    await page.locator(".nav-sub:not(.leaving) .nav-s").nth(3).click();
    await page.waitForSelector("#view-context input.ch-check:not([disabled])");
    await page.locator("#view-context input.ch-check:not([disabled])").first().check();
    await page.locator("#view-context .ch-card button.pri").last().click();
    await page.waitForFunction(() => document.querySelectorAll("#view-context .ch-card .ch-row-r button").length >= 2);
    assert.ok(calls.some((c) => c.path === "/api/context/tune/apply" && c.body.ids.includes("tooltune:disable:github")), `${lang}: tool tune applied`);
    // Click Undo
    await page.locator("#view-context .ch-card .ch-row-r button:not(.pri)").last().click();
    await page.waitForTimeout(150);
    assert.ok(calls.some((c) => c.path === "/api/context/tune/undo"), `${lang}: tool tune undone`);

    // 5. Clean tab -> Security findings visible -> Select low-risk -> Apply
    await page.locator(".nav-sub:not(.leaving) .nav-s").nth(4).click();
    await page.waitForSelector("#view-context .ch-kpi");
    await page.locator("#view-context .ch-sec-head .ch-row-r button").first().click();
    await page.locator("#view-context .ch-sec-head .ch-row-r button.pri").click();
    await page.waitForTimeout(150);
    assert.ok(calls.some((c) => c.path === "/api/context/clean/apply" && c.body.ids.includes("clean:memory:m-stale")), `${lang}: clean applied`);

    // No uncaught JS errors and no horizontal overflow
    assert.deepEqual(errors, [], `${lang}: unexpected pageerror`);
    const overflow = await page.evaluate(() => {
      const v = document.querySelector("#view-context");
      return v.scrollWidth - v.clientWidth;
    });
    assert.ok(overflow <= 2, `${lang}: horizontal overflow ${overflow}px`);
    await context.close();
  }
});
