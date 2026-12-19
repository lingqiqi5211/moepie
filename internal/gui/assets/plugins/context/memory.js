// Context Hub › Memory: progressive 100-item list, interactive SVG evolution
// graph, conflict review inbox, manual CRUD, and read-only external importer.
(() => {
  const hub = window.ContextHub;
  if (!hub) return;

  let mode = "list"; // list | graph | inbox
  let query = "";
  let spaceFilter = "all";
  let statusFilter = "active";
  let kindFilter = "all";
  let shownLimit = 100;
  let graphRoot = "";
  let selectedNode = null;
  let showAddForm = false;
  let showImportForm = false;
  let projects = [];
  let draft;
  let searchTimer = 0;
  let searchSeq = 0;
  hub.registerLeave?.(() => { clearTimeout(searchTimer); searchTimer = 0; searchSeq++; draft = null; showAddForm = false; });

  const REL_COLORS = {
    evolves: "var(--c1)",
    supersedes: "var(--c5)",
    relates: "var(--c2)",
    causes: "var(--c4)",
    fixes: "var(--c3)",
    depends: "var(--c6)",
  };

  const KIND_NAMES = {
    fact: "Fact",
    rule: "Rule",
    preference: "Preference",
    procedure: "Procedure",
    reference: "Reference",
    profile: "Profile",
    episode: "Episode",
  };
  const kindLabel = (k) => t(KIND_NAMES[k] || k || "");

  const STATUS_NAMES = {
    active: "Active",
    superseded: "Superseded",
    archived: "Archived",
  };
  const statusLabel = (s) => t(STATUS_NAMES[s] || s || "");

  hub.renderers.memory = async function renderMemory(body, acts, opts) {
    clearTimeout(searchTimer);
    searchTimer = 0;
    const reindexBtn = hub.btn(t("Rebuild index"), "", () => hub.busy(reindexBtn, async () => {
      try {
        const st = await api("memory/reindex", {});
        status?.(`${t("Index rebuilt")}: ${st.total || 0}`, "ok");
        if (hub.isActive()) hub.loadActive();
      } catch (e) {
        status?.(e.message, "err");
      }
    }));
    if (hub.projectSpace) {
      spaceFilter = hub.projectSpace;
      hub.projectSpace = null;
      shownLimit = 100;
      graphRoot = "";
      selectedNode = null;
      mode = "list";
    }
    if (opts?.draft) {
      draft = opts.draft;
      showAddForm = true;
      showImportForm = false;
      spaceFilter = draft.space;
      statusFilter = "active";
      kindFilter = "all";
      query = "";
      mode = "list";
    }
    acts.replaceChildren(
      hub.btn(t("Organize"), "", () => hub.setTab("organize")),
      hub.btn(t("Add memory"), "pri", () => { draft = null; showAddForm = !showAddForm; showImportForm = false; hub.loadActive(); }),
      hub.btn(t("Import external"), "", () => { draft = null; showImportForm = !showImportForm; showAddForm = false; hub.loadActive(); }),
      reindexBtn
    );

    const [access, stats, inboxRes] = await Promise.all([
      api("memory/connections"),
      api("memory/stats?days=7"),
      api("memory/inbox"),
    ]);
    if (opts?.stale?.()) return;
    const inboxItems = inboxRes.items || [];

    const frag = document.createDocumentFragment();

    // 1. Top 4 KPI tiles
    const kpis = el("div", "ch-kpis");
    const addKPI = (l, v, s) => {
      const c = el("div", "ch-kpi");
      c.append(el("div", "ch-kpi-l", l), el("div", "ch-kpi-v", v), el("div", "ch-kpi-s", s));
      kpis.append(c);
    };
    addKPI(t("Active memories"), String(stats.totalActive || 0), `${(stats.spaces || []).length} ${t("spaces")}`);
    addKPI(t("Superseded / Archived"), `${stats.totalSuperseded || 0} / ${stats.totalArchived || 0}`, t("Markdown source of truth"));
    addKPI(t("Graph edges"), String(stats.totalEdges || 0), t("Directed evolution links"));
    addKPI(t("Conflict inbox"), String(inboxItems.length), inboxItems.length ? t("Awaiting your decision") : t("No pending conflicts"));
    projects = access.projects || [];
    frag.append(kpis, hub.connections(access, opts));

    // Optional Add Memory form
    if (showAddForm) {
      frag.append(buildAddForm(access.readOnly));
    }
    if (showImportForm) {
      frag.append(buildImportForm());
    }

    // 2. Mode switcher + filters
    const bar = el("div", "ch-sec-head");
    const modeSeg = segs([
      ["list", t("Paginated list")],
      ["graph", t("Knowledge graph")],
      ["inbox", `${t("Conflict inbox")} (${inboxItems.length})`],
    ], mode, (v) => { mode = v; hub.loadActive(); });
    bar.append(modeSeg);

    const resultsHost = el("div", "ch-sec");
    const fetchList = async () => {
      const sq = `memory?limit=${shownLimit}&offset=0&status=${encodeURIComponent(statusFilter)}` +
        (spaceFilter !== "all" ? `&space=${encodeURIComponent(spaceFilter)}` : "") +
        (kindFilter !== "all" ? `&kind=${encodeURIComponent(kindFilter)}` : "") +
        (query.trim() ? `&q=${encodeURIComponent(query.trim())}` : "");
      const mySeq = ++searchSeq;
      try {
        const res = await api(sq);
        if (opts?.stale?.() || mySeq !== searchSeq) return;
        resultsHost.replaceChildren(buildListView(res));
      } catch (e) {
        if (!opts?.stale?.() && mySeq === searchSeq) {
          resultsHost.replaceChildren(el("div", "ch-empty", String(e?.message || e)));
        }
      }
    };

    if (mode !== "inbox") {
      const ctrls = el("div", "ch-controls");
      const spaceOpts = [{ v: "all", name: t("All spaces") }];
      for (const sp of (stats.spaces || [])) {
        spaceOpts.push({ v: sp.space, name: `${projects.find(p => p.space === sp.space)?.dir || sp.space} (${sp.active})` });
      }
      if (!spaceOpts.some(item => item.v === spaceFilter)) {
        spaceOpts.push({ v: spaceFilter, name: projects.find(p => p.space === spaceFilter)?.dir || spaceFilter });
      }
      ctrls.append(magpie.ui.menu(spaceOpts, spaceFilter, "All spaces", (v) => {
        draft = null;
        showAddForm = false;
        spaceFilter = v;
        shownLimit = 100;
        graphRoot = "";
        selectedNode = null;
        hub.loadActive();
      }));

      if (mode === "list") {
        const stOpts = [
          { v: "active", name: t("Active") },
          { v: "superseded", name: t("Superseded") },
          { v: "archived", name: t("Archived") },
          { v: "all", name: t("All") },
        ];
        const stMenu = magpie.ui.menu(stOpts, statusFilter, "Status", (v) => {
          statusFilter = v;
          shownLimit = 100;
          hub.loadActive();
        });

        const qIn = el("input", "ch-input");
        qIn.placeholder = t("Search memories (EN / CJK FTS5)…");
        qIn.setAttribute("aria-label", t("Search memories (EN / CJK FTS5)…"));
        qIn.value = query;
        let composing = false;
        const scheduleSearch = () => {
          query = qIn.value;
          clearTimeout(searchTimer);
          searchTimer = setTimeout(() => { shownLimit = 100; fetchList(); }, 220);
        };
        qIn.addEventListener("compositionstart", () => { composing = true; });
        qIn.addEventListener("compositionend", () => { composing = false; scheduleSearch(); });
        qIn.oninput = () => { if (!composing) scheduleSearch(); };
        ctrls.append(stMenu, qIn);
      }
      bar.append(ctrls);
    }
    frag.append(bar);

    // 3. Mode content
    if (mode === "inbox") {
      frag.append(buildInboxView(inboxItems));
    } else if (mode === "graph") {
      const buildGQ = () => `memory/graph?depth=2` +
        (graphRoot ? `&id=${encodeURIComponent(graphRoot)}` : "") +
        (spaceFilter !== "all" ? `&space=${encodeURIComponent(spaceFilter)}` : "");
      let graph = null;
      let graphErr = null;
      try {
        graph = await api(buildGQ());
      } catch (e) {
        if (opts?.stale?.()) return;
        if (graphRoot) {
          const missingId = graphRoot;
          graphRoot = "";
          selectedNode = null;
          try {
            graph = await api(buildGQ());
            if (opts?.stale?.()) return;
            status?.(t("Graph root {id} is no longer available; showing whole space", { id: missingId }), "warn");
          } catch (e2) {
            graphErr = e2;
          }
        } else {
          graphErr = e;
        }
      }
      if (opts?.stale?.()) return;
      if (graphErr) {
        const errSec = el("div", "ch-sec");
        errSec.append(el("div", "ch-empty", String(graphErr?.message || graphErr)));
        const rec = el("div", "ch-row-r");
        rec.append(hub.btn(t("Show whole space"), "", () => {
          graphRoot = "";
          selectedNode = null;
          spaceFilter = "all";
          hub.loadActive();
        }));
        errSec.append(rec);
        frag.append(errSec);
      } else {
        frag.append(buildGraphView(graph));
      }
    } else {
      const sq = `memory?limit=${shownLimit}&offset=0&status=${encodeURIComponent(statusFilter)}` +
        (spaceFilter !== "all" ? `&space=${encodeURIComponent(spaceFilter)}` : "") +
        (kindFilter !== "all" ? `&kind=${encodeURIComponent(kindFilter)}` : "") +
        (query.trim() ? `&q=${encodeURIComponent(query.trim())}` : "");
      const res = await api(sq);
      if (opts?.stale?.()) return;
      resultsHost.replaceChildren(buildListView(res));
      frag.append(resultsHost);
    }

    body.replaceChildren(frag);
  };

  function buildAddForm(readOnly) {
    const source = draft;
    const card = el("div", "ch-card");
    card.append(el("span", "ch-sec-title", t("New memory")));
    const form = el("div", "ch-form");
    const titleIn = el("input", "ch-input");
    titleIn.placeholder = t("Title");
    titleIn.setAttribute("aria-label", t("Title"));
    const spaceIn = el("input", "ch-input");
    spaceIn.placeholder = t("Space (default: global)");
    spaceIn.setAttribute("aria-label", t("Space (default: global)"));
    spaceIn.value = spaceFilter !== "all" ? spaceFilter : "global";
    let pickedKind = "fact";
    const kindMenu = magpie.ui.menu(
      ["fact", "rule", "preference", "procedure", "reference", "profile", "episode"].map((k) => ({ v: k, name: kindLabel(k) })),
      pickedKind,
      "Kind",
      (v) => { pickedKind = v; }
    );
    const tagsIn = el("input", "ch-input");
    tagsIn.placeholder = t("Tags (comma separated)");
    tagsIn.setAttribute("aria-label", t("Tags (comma separated)"));
    const bodyIn = el("textarea", "ch-textarea ch-form-full");
    bodyIn.placeholder = t("Memory content in Markdown…");
    bodyIn.setAttribute("aria-label", t("Memory content in Markdown…"));
    const makePicker = () => hub.projectPicker(projects, spaceIn.value, (space) => { spaceIn.value = space; updateShare(); });
    let picker = makePicker();
    const share = hub.shareOption();
    const updateShare = () => { share.wrap.hidden = readOnly || spaceIn.value !== "global"; };
    spaceIn.onchange = () => {
      const next = makePicker();
      picker.replaceWith(next);
      picker = next;
      updateShare();
    };
    spaceIn.oninput = updateShare;
    if (draft) { spaceIn.readOnly = true; picker.disabled = true; }
    updateShare();
    form.append(titleIn, picker, kindMenu, tagsIn, spaceIn, share.wrap, bodyIn);
    if (source) card.append(
      el("p", "ch-note", source.evidence.sessionKey + " · #" + source.evidence.messageId),
      el("div", "ch-evidence", source.ask),
      el("p", "ch-note", t("Check the project entries below before saving. You can update an existing decision using this turn."))
    );

    const foot = el("div", "ch-row-r");
    const saveBtn = hub.btn(t("Save"), "pri", () => hub.busy(saveBtn, async () => {
      try {
        const tags = tagsIn.value.split(",").map((x) => x.trim()).filter(Boolean);
        const result = await api("memory", {
          title: titleIn.value,
          body: bodyIn.value,
          space: spaceIn.value || "global",
          kind: pickedKind,
          tags,
          importance: 0.75,
          shared: spaceIn.value === "global" && share.box.checked,
          evidence: source?.evidence,
        });
        if (!card.isConnected) return;
        showAddForm = false;
        draft = null;
        status?.(source && result.added === false ? t("Already saved from this turn") : t("Memory saved"), "ok");
        if (hub.isActive()) hub.loadActive();
      } catch (e) {
        status?.(e.message, "err");
      }
    }));
    foot.append(
      saveBtn,
      hub.btn(t("Cancel"), "", () => { draft = null; showAddForm = false; hub.loadActive(); })
    );
    card.append(form, foot);
    return card;
  }

  function buildImportForm() {
    const card = el("div", "ch-card");
    card.append(
      el("span", "ch-sec-title", t("Read-only external import")),
      el("p", "ch-note", t("Import from claude-mem SQLite (copied read-only to protect WAL) or an existing Markdown folder without modifying source files."))
    );
    const controls = el("div", "ch-controls");
    let importKind = "claude-mem";
    const placeholderFor = (k) => k === "markdown"
      ? t("Path to a folder containing .md files")
      : t("Optional path (empty auto-detects ~/.claude-mem/claude-mem.db)");
    const pathIn = el("input", "ch-input");
    pathIn.placeholder = placeholderFor(importKind);
    pathIn.setAttribute("aria-label", t("Import path"));
    const kindSeg = segs([
      ["claude-mem", "claude-mem SQLite"],
      ["markdown", "Markdown"],
    ], importKind, (v) => {
      importKind = v;
      pathIn.placeholder = placeholderFor(v);
    });
    const goBtn = hub.btn(t("Import now"), "pri", () => hub.busy(goBtn, async () => {
      try {
        const rep = await api("memory/import", { kind: importKind, path: pathIn.value.trim() });
        status?.(`${t("Imported")}: ${rep.imported}, ${t("Skipped")}: ${rep.skipped}`, "ok");
        showImportForm = false;
        if (hub.isActive()) hub.loadActive();
      } catch (e) {
        status?.(e.message, "err");
      }
    }));
    controls.append(kindSeg, pathIn, goBtn, hub.btn(t("Cancel"), "", () => { showImportForm = false; hub.loadActive(); }));
    card.append(controls);
    return card;
  }

  function buildListView(res) {
    const sec = el("div", "ch-sec");
    const hits = res.hits || [];
    if (!hits.length) {
      sec.append(el("div", "ch-empty", t("No memories match the current filter.")));
      return sec;
    }
    const list = el("div", "ch-list");
    for (const h of hits) {
      const m = h.memory;
      const row = el("div", "ch-row");
      const l = el("div", "ch-row-l");
      const title = el("div", "ch-row-t");
      title.append(
        el("span", "ch-mono", m.id),
        el("span", "", m.title),
        hub.tag(projects.find(p => p.space === m.space)?.dir || m.space, "accent"),
        hub.tag("v" + m.version),
        hub.tag(kindLabel(m.kind), "")
      );
      if (m.fixed) title.append(hub.tag(t("Fixed"), "good"));
      if (m.status !== "active") title.append(hub.tag(statusLabel(m.status), "warn"));

      const bodyPreview = (m.body || "").length > 220 ? m.body.slice(0, 220) + "…" : (m.body || "");
      const meta = el("div", "ch-row-m", bodyPreview);
      l.append(title, meta);
      if (m.evidence?.sessionKey) {
        const ref = m.evidence.sessionKey, cut = ref.indexOf(":");
        const turn = m.evidence.messageId;
        if (cut > 0 && cut < ref.length - 1 && !featuresOff.has("sessions")) {
          const source = t("Open in Sessions") + " · " + ref.slice(0, cut) + (turn ? " #" + turn : "");
          l.append(hub.btn(source, "ch-task-link", (e) => magpie.call("sessions", "reveal", { agent: ref.slice(0, cut), id: ref.slice(cut + 1) }, e)));
        }
      }

      if (h.directLinks?.length) {
        const lkRow = el("div", "ch-row-m");
        lkRow.textContent = h.directLinks.slice(0, 4).map((e) =>
          e.srcId === m.id ? `→ [${e.rel}] ${e.dstTitle || e.dstId}` : `← [${e.rel}] ${e.srcTitle || e.srcId}`
        ).join("  ·  ");
        l.append(lkRow);
      }

      const r = el("div", "ch-row-r");
      if (m.status === "active") {
        const source = draft?.space === m.space ? draft : null;
        r.append(hub.btn(source ? t("Update from this turn") : t("Evolve & replace"), "", () => hub.revisionForm(m, l, source)));
      }
      r.append(hub.btn(t("Graph"), "", () => {
        graphRoot = m.id;
        selectedNode = m;
        mode = "graph";
        hub.loadActive();
      }));
      if (m.status === "archived") {
        const restBtn = hub.btn(t("Restore"), "", () => hub.busy(restBtn, async () => {
          try {
            await api("memory/status", { ids: [m.id], status: "active" });
            status?.(t("Memory restored"), "ok");
            if (hub.isActive()) hub.loadActive();
          } catch (e) { status?.(e.message, "err"); }
        }));
        r.append(restBtn);
      } else {
        const archBtn = hub.btn(t("Archive"), "", () => hub.busy(archBtn, async () => {
          if (m.fixed) {
            const ok = await confirmAction(
              t("Archive fixed memory?"),
              t("This memory is pinned/fixed. Archiving hides it from active recall until restored."),
              t("Archive")
            );
            if (!ok) return;
          }
          try {
            await api("memory/status", { ids: [m.id], status: "archived" });
            status?.(t("Memory archived"), "ok");
            if (hub.isActive()) hub.loadActive();
          } catch (e) { status?.(e.message, "err"); }
        }));
        r.append(archBtn);
      }
      row.append(l, r);
      list.append(row);
    }
    sec.append(list);

    if (res.hasMore) {
      const more = el("div", "ch-row-r");
      more.append(hub.btn(`${t("Show more")} (${hits.length} / ${res.total})`, "", () => {
        shownLimit += 100;
        hub.loadActive();
      }));
      sec.append(more);
    }
    return sec;
  }

  function buildGraphView(graph) {
    const sec = el("div", "ch-sec");
    if (graphRoot) {
      const top = el("div", "ch-controls");
      top.append(
        el("span", "ch-note", `${t("Root node")}: ${graphRoot}`),
        hub.btn(t("Show whole space"), "", () => { graphRoot = ""; selectedNode = null; hub.loadActive(); })
      );
      sec.append(top);
    }

    const nodes = graph.nodes || [];
    const edges = graph.edges || [];
    if (!nodes.length) {
      sec.append(el("div", "ch-empty", t("No memory nodes in this space yet.")));
      return sec;
    }

    const wrap = el("div", "ch-graph-wrap");
    const W = 620, H = 340, cx = W / 2, cy = H / 2;
    const svgNS = "http://www.w3.org/2000/svg";
    const svg = document.createElementNS(svgNS, "svg");
    svg.setAttribute("viewBox", `0 0 ${W} ${H}`);
    svg.setAttribute("class", "ch-graph-svg");
    svg.setAttribute("role", "img");
    svg.setAttribute("aria-label", t("Knowledge graph"));

    const defs = document.createElementNS(svgNS, "defs");
    const marker = document.createElementNS(svgNS, "marker");
    marker.setAttribute("id", "ch-arrow");
    marker.setAttribute("viewBox", "0 0 8 8");
    marker.setAttribute("refX", "7");
    marker.setAttribute("refY", "4");
    marker.setAttribute("markerWidth", "6");
    marker.setAttribute("markerHeight", "6");
    marker.setAttribute("orient", "auto-start-reverse");
    const arrowPath = document.createElementNS(svgNS, "path");
    arrowPath.setAttribute("d", "M 0 1 L 7 4 L 0 7 z");
    arrowPath.setAttribute("fill", "var(--muted)");
    marker.append(arrowPath);
    defs.append(marker);
    svg.append(defs);

    const pos = {};
    const count = Math.min(nodes.length, 24);
    const shown = nodes.slice(0, count);
    shown.forEach((n, idx) => {
      if (idx === 0 && graphRoot && n.id === graphRoot) {
        pos[n.id] = { x: cx, y: cy };
      } else {
        const ring = idx < 10 ? 112 : 148;
        const angle = (idx / Math.max(1, count)) * Math.PI * 2 - Math.PI / 2;
        pos[n.id] = { x: cx + Math.cos(angle) * (ring + 78), y: cy + Math.sin(angle) * (ring - 8) };
      }
    });

    // Combine parallel edges sharing (srcId, dstId) so labels never collide.
    const edgeGroups = new Map();
    for (const e of edges) {
      if (!pos[e.srcId] || !pos[e.dstId]) continue;
      const key = `${e.srcId}=>${e.dstId}`;
      const grp = edgeGroups.get(key) || { srcId: e.srcId, dstId: e.dstId, rels: [] };
      if (!grp.rels.includes(e.rel)) grp.rels.push(e.rel);
      edgeGroups.set(key, grp);
    }

    // Draw directed edges with clean combined labels
    for (const grp of edgeGroups.values()) {
      const a = pos[grp.srcId], b = pos[grp.dstId];
      const dx = b.x - a.x, dy = b.y - a.y;
      const dist = Math.hypot(dx, dy) || 1;
      const trim = Math.min(26, dist * 0.25);
      const x1 = a.x + (dx / dist) * trim, y1 = a.y + (dy / dist) * trim;
      const x2 = b.x - (dx / dist) * trim, y2 = b.y - (dy / dist) * trim;

      const line = document.createElementNS(svgNS, "line");
      line.setAttribute("x1", x1.toFixed(1));
      line.setAttribute("y1", y1.toFixed(1));
      line.setAttribute("x2", x2.toFixed(1));
      line.setAttribute("y2", y2.toFixed(1));
      line.setAttribute("stroke", REL_COLORS[grp.rels[0]] || "var(--muted)");
      line.setAttribute("stroke-opacity", "0.75");
      line.setAttribute("stroke-width", "1.6");
      line.setAttribute("marker-end", "url(#ch-arrow)");
      svg.append(line);

      const mx = (x1 + x2) / 2, my = (y1 + y2) / 2;
      const lbl = document.createElementNS(svgNS, "text");
      lbl.setAttribute("x", mx.toFixed(1));
      lbl.setAttribute("y", (my + 3).toFixed(1));
      lbl.setAttribute("font-size", "9.5");
      lbl.setAttribute("fill", "var(--fg-2)");
      lbl.setAttribute("paint-order", "stroke");
      lbl.setAttribute("stroke", "var(--card-2)");
      lbl.setAttribute("stroke-width", "4");
      lbl.setAttribute("stroke-linejoin", "round");
      lbl.setAttribute("text-anchor", "middle");
      lbl.textContent = grp.rels.join(" · ");
      svg.append(lbl);
    }

    // Draw nodes
    for (const n of shown) {
      const p = pos[n.id];
      const g = document.createElementNS(svgNS, "g");
      g.setAttribute("class", "ch-node");
      g.setAttribute("tabindex", "0");
      g.setAttribute("role", "button");
      g.setAttribute("aria-label", `${n.title || n.id} (${kindLabel(n.kind)}, ${n.space})`);
      const rect = document.createElementNS(svgNS, "rect");
      rect.setAttribute("x", p.x - 69);
      rect.setAttribute("y", p.y - 16);
      rect.setAttribute("width", "138");
      rect.setAttribute("height", "32");
      rect.setAttribute("rx", "7");
      rect.setAttribute("fill", "var(--card)");
      rect.setAttribute("stroke", n.status === "superseded" ? "var(--muted)" : (n.id === graphRoot ? "var(--accent)" : "var(--line)"));
      if (n.status === "superseded") rect.setAttribute("stroke-dasharray", "3 2");
      rect.setAttribute("stroke-width", n.id === graphRoot ? "2" : "1.2");

      const txt = document.createElementNS(svgNS, "text");
      txt.setAttribute("x", p.x);
      txt.setAttribute("y", p.y + 4);
      txt.setAttribute("font-size", "10");
      txt.setAttribute("fill", "var(--fg)");
      txt.setAttribute("text-anchor", "middle");
      const label = (n.title || n.id);
      txt.textContent = label.length > 16 ? label.slice(0, 16) + "…" : label;

      g.append(rect, txt);
      const activate = () => {
        selectedNode = n;
        graphRoot = n.id;
        hub.loadActive();
      };
      g.onclick = activate;
      g.onkeydown = (e) => {
        if (e.key === "Enter" || e.key === " ") {
          e.preventDefault();
          activate();
        }
      };
      svg.append(g);
    }

    const detail = el("div", "ch-card");
    const cur = nodes.find((x) => x.id === selectedNode?.id) || shown[0];
    detail.append(
      el("span", "ch-sec-title", cur.title || cur.id),
      el("div", "ch-row-m", `ID: ${cur.id} · ${cur.space} · ${kindLabel(cur.kind)} · ${statusLabel(cur.status)}`),
      cur.sourceThread ? el("div", "ch-row-m", `${t("Source session")}: ${cur.sourceThread}`) : el("div", "ch-row-m", t("Click any node to center its 2-hop evolution subgraph."))
    );
    const relEdges = edges.filter((e) => e.srcId === cur.id || e.dstId === cur.id);
    if (relEdges.length) {
      const ul = el("div", "ch-list");
      for (const e of relEdges.slice(0, 8)) {
        ul.append(el("div", "ch-row-m", e.srcId === cur.id ? `→ [${e.rel}] ${e.dstId} ${e.note || ""}` : `← [${e.rel}] ${e.srcId} ${e.note || ""}`));
      }
      detail.append(ul);
    }
    wrap.append(svg, detail);
    sec.append(wrap);
    return sec;
  }

  function buildInboxView(items) {
    const sec = el("div", "ch-sec");
    if (!items.length) {
      sec.append(el("div", "ch-empty", t("No high-weight or fixed memory conflicts waiting for review.")));
      return sec;
    }
    const list = el("div", "ch-list");
    for (const it of items) {
      const card = el("div", "ch-card");
      const head = el("div", "ch-sec-head");
      const left = el("div", "ch-row-t");
      left.append(hub.tag(t("Memory conflict"), "warn"), el("span", "", it.conflictTitle || it.conflictId));
      head.append(left, el("span", "ch-note", it.reason || ""));

      const diff = el("div", "ch-diff");
      const oldBox = el("div", "ch-diff-box");
      oldBox.append(
        el("strong", "", `${t("Existing")} (${it.conflictFixed ? t("Fixed") : t("Importance {n}", { n: it.conflictImportance })})`),
        el("div", "", it.conflictBody || "")
      );
      const newBox = el("div", "ch-diff-box");
      newBox.append(
        el("strong", "", t("New distilled candidate")),
        el("div", "", `${it.candidate?.title || ""}: ${it.candidate?.body || ""}`),
        it.sourceQuote ? el("div", "ch-note", `"${it.sourceQuote}"`) : el("span")
      );
      diff.append(oldBox, newBox);

      const act = el("div", "ch-row-r");
      let busy = false;
      const btns = [];
      const resolve = async (action) => {
        if (busy) return;
        busy = true;
        for (const b of btns) b.disabled = true;
        try {
          await api("memory/inbox/resolve", { id: it.id, action });
          status?.(t("Conflict resolved"), "ok");
          if (hub.isActive()) hub.loadActive();
        } catch (e) {
          busy = false;
          for (const b of btns) b.disabled = false;
          status?.(e.message, "err");
        }
      };
      btns.push(
        hub.btn(t("Evolve & replace"), "pri", () => resolve("evolve")),
        hub.btn(t("Keep existing"), "", () => resolve("keep")),
        hub.btn(t("Keep both & link"), "", () => resolve("coexist"))
      );
      act.append(...btns);
      card.append(head, diff, act);
      list.append(card);
    }
    sec.append(list);
    return sec;
  }
})();
