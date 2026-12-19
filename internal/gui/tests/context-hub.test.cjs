// Context workbench, three entries and their secondary tools.
// Review, diagnostics, project memory, reversible actions,
// confirmation and security findings,
// accessibility attributes, zero page errors, and zero overflow at 1200px & 380px.
const assert = require("node:assert/strict");
const fs = require("node:fs/promises");
const path = require("node:path");
const { test } = require("node:test");
const { chromium, webkit } = require("playwright");

function testHub(name, run) {
  for (const engine of (process.env.BROWSER ? [process.env.BROWSER] : ["chromium", "webkit"])) {
    test(`${engine}: ${name}`, async (t) => {
      const browser = await (engine === "webkit" ? webkit.launch() : chromium.launch({ channel: process.env.CHROMIUM_CHANNEL || "chromium" }));
      t.after(() => browser.close());
      await run(browser);
    });
  }
}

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
    const json = (data, status = 200) => route.fulfill({ status, json: data });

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
    if (url.pathname === "/api/context/experience") return json({ projects: [], counts: { states: { pending: 1, unknown: 2 }, total: 4, rated: 1, miss: 1, failed: 0 } });
    if (url.pathname === "/api/context/changes") return json({ changes: [] });
    if (url.pathname === "/api/memory/connections") return json({ projects: [] });
    if (url.pathname === "/api/context") return json({ agents: [], sessions: [] });
    if (url.pathname === "/api/context/hub/config") {
      if (route.request().method() === "POST") {
        const b = JSON.parse(route.request().postData() || "{}");
        toolTuneOn = !!b.toolTuneOn;
        calls.push({ path: url.pathname, body: b });
      }
      return json({ toolTuneOn, distillDays: 7, cleanSessionDays: 30, cleanMemoryDays: 30 });
    }
    if (url.pathname === "/api/context/review") {
      const agent = url.searchParams.get("agent") || "";
      calls.push({ path: url.pathname, agent });
      if (agent === "codex") {
        return json({
          days: 7,
          agent: "codex",
          availableAgents: ["claude", "codex"],
          summary: { sessions: 0, gatewayRequests: 0, cacheHitRate: 0, baselineShare: 0, compacts: 0, errors: 0, anomalyCount: 0, pendingDistill: 0 },
          parts: [],
          signals: [],
          anomalies: [],
          assets: { tools: [], skills: [], instructions: [] },
        });
      }
      return json({
        days: 7,
        agent,
        availableAgents: ["claude", "codex"],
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
        anomalies: [
          { agent: "claude", sessionId: "s1", title: "Gateway refactor", peakTokens: 175000, window: 200000, peakFill: 0.875, compacts: 3, errors: 1, reasons: ["giant", "compact_loop", "distill_pending"], distillStatus: "pending", memoriesCount: 3 },
        ],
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
      return json({ days: 7, totalActive: 3, totalSuperseded: 1, totalArchived: 0, totalEdges: 2, pendingInbox: inbox.length, spaces: [{ space: "moepie", active: 2 }, { space: "global", active: 1 }], daily: [] });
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
      const id = url.searchParams.get("id") || "";
      const space = url.searchParams.get("space") || "";
      calls.push({ path: url.pathname, id, space });
      if (id === "mem-gone") {
        return json({ error: "memory node not found" }, 404);
      }
      return json({
        rootId: id || "mem-1",
        depth: 2,
        nodes: [
          { id: "mem-1", title: "Release policy", space: "global", kind: "rule", status: "active", degree: 1 },
          { id: "mem-2", title: "Plugin boundary", space: "moepie", kind: "rule", status: "active", degree: 1 },
          { id: "mem-gone", title: "Deleted node", space: "moepie", kind: "fact", status: "active", degree: 0 },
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
        replay: {
          days: 7,
          agents: [
            {
              agent: "codex",
              advice: [
                {
                  knob: "compact",
                  model: "gpt-5.4",
                  own: { model: "gpt-5.4", value: 170000 },
                  compact: { current: 200000, best: 120000, cost: 1000, low: 800 },
                  setting: { value: "200000", ours: false },
                },
                {
                  knob: "cache_ttl",
                  ttl: { current: "5m", best: "1h", cost: 1000, low: 850 },
                  setting: { value: "5m", ours: true },
                },
              ],
            },
          ],
        },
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
            { id: "clean:skill:missing:broken", assetKind: "skill", risk: "low", action: "remove_skill", title: "Broken skill link", reason: "Missing on disk", target: "broken", canAutoApply: true, canUndo: false },
            { id: "clean:skill:scan:sketchy", assetKind: "skill", risk: "high", action: "advisory", title: "Security review needed for sketchy", reason: "Remote curl|bash", target: "sketchy", canAutoApply: false, canUndo: false },
          ],
          findings: [{ targetKind: "skill", targetName: "sketchy", kind: "remote_exec", severity: "high", file: "SKILL.md", line: 2, excerpt: "curl ... | bash", message: "Downloads remote script" }],
          counts: { memory: 1, skill: 2 },
        },
        undo: cleanUndos,
      });
    }
    if (url.pathname === "/api/context/clean/apply") {
      const b = JSON.parse(route.request().postData() || "{}");
      calls.push({ path: url.pathname, body: b });
      cleanUndos = [{ id: "undo-c1", scope: "clean", title: "Cleaned 1 item", undone: false }];
      return json({ applied: cleanUndos[0], undo: cleanUndos });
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

testHub("Context Hub 3-tab workflow (en & zh)", async (browser) => {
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

    // Verify ARIA tab attributes on the tablist
    const tabMeta = await page.evaluate(() => {
      const strip = document.querySelector("#view-context .lib-tabs");
      const tabs = [...strip.querySelectorAll("button.opt")];
      return {
        listLabel: strip.getAttribute("aria-label"),
        roles: tabs.map((b) => b.getAttribute("role")),
        selected: tabs.map((b) => b.getAttribute("aria-selected")),
      };
    });
    assert.ok(tabMeta.listLabel, `${lang}: tablist must have aria-label`);
    assert.deepEqual(tabMeta.roles, ["tab", "tab", "tab"], `${lang}: all 3 buttons need role=tab`);
    assert.equal(tabMeta.selected.filter((x) => x === "true").length, 1, `${lang}: exactly one tab aria-selected=true`);

    assert.equal(await page.locator(".ch-review-summary .ch-kpi-v").first().innerText(), "1 / 4");
    await page.locator("#ctxHubActs .ch-btn").first().click();
    await page.waitForSelector("#view-context .ch-sec .ch-row");
    // 1. Review tab: +N memories i18n check, agent filter non-trap, and Markdown export
    const reviewText = await page.locator("#view-context").innerText();
    assert.ok(!reviewText.includes("记忆整理模型"), `${lang}: +N memories must not use Codex memories model label`);
    assert.ok(
      reviewText.includes(lang === "zh" ? "+3 条记忆" : "+3 memories"),
      `${lang}: expected localized +3 memories badge`
    );

    // Filter to codex (0 sessions) -> agent filter bar must stay visible & recoverable
    const agentSegs = page.locator("#view-context .ch-sec").first().locator(".segs button.opt");
    await Promise.all([
      page.waitForResponse((r) => r.url().includes("/api/context/review") && r.url().includes("agent=codex")),
      agentSegs.filter({ hasText: "codex" }).click(),
    ]);
    await page.waitForFunction(() => document.querySelectorAll("#view-context .ch-sec")[0]?.querySelectorAll(".segs button.opt").length === 3);
    // Recover back to All
    await Promise.all([
      page.waitForResponse((r) => r.url().includes("/api/context/review") && !r.url().includes("agent=")),
      page.locator("#view-context .ch-sec").first().locator(".segs button.opt").first().click(),
    ]);
    await page.waitForSelector("#view-context .ch-sec .ch-row");

    // Export review
    await Promise.all([
      page.waitForResponse((r) => r.url().includes("/api/context/review/export")),
      page.locator("#view-context .ch-headacts button.pri").click(),
    ]);
    await page.waitForSelector("#view-context pre.ch-pre");
    assert.ok(calls.some((c) => c.path === "/api/context/review/export"), `${lang}: export called`);

    // Verify sidebar rendered all 3 sub-nav items under Context
    const subCount = await page.locator(".nav-sub:not(.leaving) .nav-s").count();
    assert.equal(subCount, 3, `${lang}: expected 3 sidebar sub-tabs under Context`);

    // 2. Memory tab -> Graph (a11y, space switch clears graphRoot, 404 recovery) -> Conflict Inbox
    await page.locator(".nav-sub:not(.leaving) .nav-s").nth(2).click();
    await page.waitForSelector("#view-context .ch-row");
    // Switch to Graph
    await Promise.all([
      page.waitForResponse((r) => r.url().includes("/api/memory/graph")),
      page.locator("#view-context .ch-sec-head .segs button").nth(1).click(),
    ]);
    await page.waitForSelector("#view-context svg.ch-graph-svg g.ch-node");

    // Check SVG accessibility
    const graphA11y = await page.evaluate(() => {
      const svg = document.querySelector("#view-context svg.ch-graph-svg");
      const nodes = [...svg.querySelectorAll("g.ch-node")];
      return {
        svgRole: svg.getAttribute("role"),
        svgLabel: svg.getAttribute("aria-label"),
        nodeAttrs: nodes.map((n) => ({
          tabindex: n.getAttribute("tabindex"),
          role: n.getAttribute("role"),
          label: n.getAttribute("aria-label"),
        })),
      };
    });
    assert.equal(graphA11y.svgRole, "img", `${lang}: graph svg role=img`);
    assert.ok(graphA11y.svgLabel, `${lang}: graph svg aria-label`);
    assert.ok(graphA11y.nodeAttrs.length >= 3, `${lang}: expected graph nodes`);
    for (const na of graphA11y.nodeAttrs) {
      assert.equal(na.tabindex, "0", `${lang}: node tabindex=0`);
      assert.equal(na.role, "button", `${lang}: node role=button`);
      assert.ok(na.label, `${lang}: node aria-label`);
    }

    // Center on mem-2, then switch space -> graphRoot must be cleared
    await Promise.all([
      page.waitForResponse((r) => r.url().includes("/api/memory/graph") && r.url().includes("id=mem-2")),
      page.locator("#view-context svg.ch-graph-svg g.ch-node").nth(1).click(),
    ]);
    await page.locator("#view-context .ch-controls button:visible").first().click();
    await Promise.all([
      page.waitForResponse((r) => r.url().includes("/api/memory/graph") && r.url().includes("space=moepie")),
      page.locator(".proto-menu button, .menu button").filter({ hasText: "moepie" }).first().click(),
    ]);
    const lastSpaceGraphCall = [...calls].reverse().find((c) => c.path === "/api/memory/graph" && c.space === "moepie");
    assert.equal(lastSpaceGraphCall?.id, "", `${lang}: switching space must clear graphRoot`);

    // Click mem-gone (404) -> auto-recovers whole-space graph without bricking Memory tab
    await Promise.all([
      page.waitForResponse((r) => r.url().includes("/api/memory/graph") && r.url().includes("id=mem-gone") && r.status() === 404),
      page.waitForResponse((r) => r.url().includes("/api/memory/graph") && !r.url().includes("id=") && r.status() === 200),
      page.locator("#view-context svg.ch-graph-svg g.ch-node").nth(2).click(),
    ]);
    await page.waitForSelector("#view-context svg.ch-graph-svg g.ch-node");
    assert.equal(await page.locator("#view-context .ch-kpi").count(), 4, `${lang}: KPIs stay intact after graph 404 recovery`);

    // Switch to Conflict inbox and resolve via Evolve
    await page.locator("#view-context .ch-sec-head .segs button").nth(2).click();
    await page.waitForSelector("#view-context .ch-diff");
    await Promise.all([
      page.waitForResponse((r) => r.url().includes("/api/memory/inbox/resolve")),
      page.locator("#view-context .ch-card button.pri").first().click(),
    ]);
    await page.waitForFunction(() => !document.querySelector("#view-context .ch-diff"));
    assert.ok(calls.some((c) => c.path === "/api/memory/inbox/resolve" && c.body.action === "evolve"), `${lang}: inbox evolved`);

    // 3. Organize tab -> Promote
    await Promise.all([
      page.waitForResponse((r) => r.url().includes("/api/context/organize")),
      page.locator("#ctxHubActs .ch-btn").first().click(),
    ]);
    await page.waitForSelector("#view-context details");
    await Promise.all([
      page.waitForResponse((r) => r.url().includes("/api/context/organize/promote")),
      page.locator("#view-context .ch-list button.pri").first().click(),
    ]);
    assert.ok(calls.some((c) => c.path === "/api/context/organize/promote" && c.body.kind === "to_skill"), `${lang}: promoted to skill`);

    await page.locator(".nav-sub:not(.leaving) .nav-s").first().click();
    await page.locator(".ch-review-summary").waitFor();
    // 4. Tune tab -> adv.own hides Apply, setting.ours + updated best shows Undo + Apply, Harness Tools Apply -> Undo
    await Promise.all([
      page.waitForResponse((r) => r.url().includes("/api/context/tune")),
      page.locator("#ctxHubActs .ch-btn").nth(1).click(),
    ]);
    await page.waitForSelector("#view-context input.ch-check:not([disabled])");

    // Verify Replay section: adv.own row has no Apply button; setting.ours row has both Undo and Apply
    const replayRows = page.locator("#view-context .ch-sec").last().locator(".ch-row");
    assert.equal(await replayRows.count(), 2, `${lang}: expected 2 replay advice rows`);
    assert.equal(await replayRows.nth(0).locator("button.pri").count(), 0, `${lang}: adv.own must hide Apply button`);
    assert.ok((await replayRows.nth(0).innerText()).includes("170K"), `${lang}: adv.own should show model own compaction note`);
    assert.equal(await replayRows.nth(1).locator("button").count(), 2, `${lang}: setting.ours with new best should show Undo and Apply independently`);

    await page.locator("#view-context input.ch-check:not([disabled])").first().check();
    await Promise.all([
      page.waitForResponse((r) => r.url().includes("/api/context/tune/apply")),
      page.locator("#view-context .ch-card button.pri").last().click(),
    ]);
    await page.waitForFunction(() => document.querySelectorAll("#view-context .ch-card .ch-row-r button").length >= 2);
    assert.ok(calls.some((c) => c.path === "/api/context/tune/apply" && c.body.ids.includes("tooltune:disable:github")), `${lang}: tool tune applied`);
    // Click Undo
    await Promise.all([
      page.waitForResponse((r) => r.url().includes("/api/context/tune/undo")),
      page.locator("#view-context .ch-card .ch-row-r button:not(.pri)").last().click(),
    ]);
    assert.ok(calls.some((c) => c.path === "/api/context/tune/undo"), `${lang}: tool tune undone`);

    await page.locator(".ch-back .ch-btn").click();
    await page.locator(".ch-review-summary").waitFor();
    // 5. Clean tab -> Select all low-risk excludes irreversible -> Confirmation dialog gates apply
    await Promise.all([
      page.waitForResponse((r) => r.url().includes("/api/context/clean/preview")),
      page.locator("#ctxHubActs .ch-btn").last().click(),
    ]);
    await page.waitForSelector("#view-context .ch-kpi");

    // Verify irreversible tag is visible
    const cleanText = await page.locator("#view-context").innerText();
    assert.ok(cleanText.includes(lang === "zh" ? "不可撤回" : "Irreversible"), `${lang}: irreversible item must display warning tag`);

    // Click "Select all low-risk" -> must only check reversible low-risk item, NOT canUndo:false
    await page.locator("#view-context .ch-sec-head .ch-row-r button").first().click();
    const checkedStates = await page.evaluate(() =>
      [...document.querySelectorAll("#view-context label.ch-row")].map((row) => ({
        title: row.innerText,
        checked: row.querySelector("input.ch-check").checked,
      }))
    );
    const revRow = checkedStates.find((x) => x.title.includes("Old superseded fact"));
    const irrevRow = checkedStates.find((x) => x.title.includes("Broken skill link"));
    assert.equal(revRow?.checked, true, `${lang}: reversible low-risk item should be selected`);
    assert.equal(irrevRow?.checked, false, `${lang}: irreversible low-risk item MUST NOT be auto-selected`);

    // Clicking "Clean selected" opens confirmation dialog; Cancel must NOT apply
    await page.locator("#view-context .ch-sec-head .ch-row-r button.pri").click();
    await page.waitForSelector("dialog.action-confirm[open]");
    await page.locator("dialog.action-confirm button:not(.primary)").click();
    await page.waitForFunction(() => !document.querySelector("dialog.action-confirm"));
    assert.ok(!calls.some((c) => c.path === "/api/context/clean/apply"), `${lang}: cancelling confirm must not call clean/apply`);

    // Clicking "Clean selected" again and accepting calls clean/apply with only reversible item
    await page.locator("#view-context .ch-sec-head .ch-row-r button.pri").click();
    await page.waitForSelector("dialog.action-confirm[open]");
    await Promise.all([
      page.waitForResponse((r) => r.url().includes("/api/context/clean/apply")),
      page.locator("dialog.action-confirm button.primary").click(),
    ]);
    const cleanCall = calls.find((c) => c.path === "/api/context/clean/apply");
    assert.ok(cleanCall, `${lang}: clean applied after confirmation`);
    assert.deepEqual(cleanCall.body.ids, ["clean:memory:m-stale"], `${lang}: only reversible item applied`);

    // No uncaught JS errors and no horizontal overflow at 1200px
    assert.deepEqual(errors, [], `${lang}: unexpected pageerror`);
    const overflow = await page.evaluate(() => {
      const v = document.querySelector("#view-context");
      return Math.max(v.scrollWidth - v.clientWidth, document.documentElement.scrollWidth - window.innerWidth);
    });
    assert.ok(overflow <= 2, `${lang}: horizontal overflow ${overflow}px at 1200px`);
    await context.close();
  }
});

testHub("Context Hub zero horizontal overflow on narrow viewport (380x720)", async (browser) => {
  const calls = [];
  const context = await browser.newContext({ viewport: { width: 380, height: 720 }, reducedMotion: "reduce" });
  const page = await context.newPage();
  page.setDefaultTimeout(6000);
  const errors = [];
  page.on("pageerror", (e) => errors.push(e.message));

  await page.route("**/*", makeServer("zh", calls));
  await page.goto("http://magpie.test/?view=context");
  await page.waitForSelector("#view-context:not([hidden])");
  await page.waitForSelector("#view-context .ch-kpi");

  const tabIds = ["review", "window", "analysis", "memory", "organize", "tune", "clean"];
  for (const id of tabIds) {
    const tabBtn = page.locator(`#view-context .lib-tabs button[data-tab="${id}"]`);
    if (await tabBtn.isVisible()) {
      await tabBtn.click();
    } else {
      await page.evaluate((tid) => window.ContextHub.setTab(tid), id);
    }
    await page.waitForFunction((tid) => window.ContextHub?.tab === tid, id);
    // Wait for loading placeholder to clear
    await page.waitForFunction(() => {
      const b = document.querySelector("#ctxHubBody");
      return b && b.children.length > 0 && !b.querySelector(".ch-empty")?.textContent?.includes("正在");
    });

    const metrics = await page.evaluate(() => ({
      docOverflow: document.documentElement.scrollWidth - window.innerWidth,
      viewOverflow: document.querySelector("#view-context").scrollWidth - document.querySelector("#view-context").clientWidth,
    }));
    assert.ok(metrics.docOverflow <= 0, `380px ${id}: documentElement overflow ${metrics.docOverflow}px`);
    assert.ok(metrics.viewOverflow <= 2, `380px ${id}: #view-context overflow ${metrics.viewOverflow}px`);
  }

  assert.deepEqual(errors, [], "380px: unexpected pageerror");
  await context.close();
});
