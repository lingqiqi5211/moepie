// Context Hub › Clean: dry-run preview across sessions, memories, skills,
// preset instructions, and MCP tools, with static security findings and Undo.
(() => {
  const hub = window.ContextHub;
  if (!hub) return;

  let kindFilter = "all";
  const selected = new Set();
  let cachedData = null;
  hub.registerLeave?.(() => { cachedData = null; });

  const LEVEL_NAMES = { low: "low", medium: "medium", high: "high" };
  const ASSET_KIND_NAMES = {
    session: "Sessions",
    memory: "Memory",
    skill: "Skill",
    instruction: "Instruction",
    tool: "Tool",
  };
  const levelLabel = (v) => t(LEVEL_NAMES[v] || v || "");
  const assetKindLabel = (v) => t(ASSET_KIND_NAMES[v] || v || "");

  hub.renderers.clean = async function renderClean(body, acts, opts) {
    const rescanBtn = hub.btn(t("Rescan dry-run"), "", () => hub.busy(rescanBtn, async () => {
      cachedData = null;
      await hub.loadActive({ force: true });
    }));
    acts.replaceChildren(rescanBtn);

    let data = cachedData;
    if (!data || opts?.force) {
      if (!data) {
        body.replaceChildren(el("div", "ch-empty", t("Scanning sessions, memories, skills and tools…")));
      }
      data = await api("context/clean/preview");
      if (opts?.stale?.()) return;
      cachedData = data;
    }

    const prev = data.preview || { items: [], findings: [], counts: {} };
    const items = prev.items || [];
    const findings = prev.findings || [];
    const undos = data.undo || [];

    const validAuto = new Set(items.filter((x) => x.canAutoApply).map((x) => x.id));
    for (const id of [...selected]) {
      if (!validAuto.has(id)) selected.delete(id);
    }

    const frag = document.createDocumentFragment();

    // 1. Summary KPIs
    const counts = prev.counts || {};
    const kpis = el("div", "ch-kpis");
    const addKPI = (l, v, s) => {
      const c = el("div", "ch-kpi");
      c.append(el("div", "ch-kpi-l", l), el("div", "ch-kpi-v", v), el("div", "ch-kpi-s", s));
      kpis.append(c);
    };
    addKPI(t("Cleanup candidates"), String(items.length), t("Dry-run only until applied"));
    addKPI(t("Sessions / Memory"), `${counts.session || 0} / ${counts.memory || 0}`, t("Active sessions & fixed memories protected"));
    addKPI(t("Skills / Instructions"), `${counts.skill || 0} / ${counts.instruction || 0}`, t("Broken links, gone agents & drift"));
    addKPI(t("Security findings"), String(findings.length), t("Static zero-network skill & MCP scan"));
    frag.append(kpis);

    // 2. Security scan alert block if any
    if (findings.length) {
      const card = el("div", "ch-card");
      card.append(
        el("span", "ch-sec-title", t("Static security findings (advisory)")),
        el("p", "ch-note", t("Inspect flagged files before keeping or removing. Moepie never alters third-party files automatically."))
      );
      const list = el("div", "ch-list");
      for (const f of findings.slice(0, 20)) {
        const row = el("div", "ch-row");
        const l = el("div", "ch-row-l");
        const title = el("div", "ch-row-t");
        title.append(
          hub.tag(levelLabel(f.severity), f.severity === "high" ? "bad" : f.severity === "medium" ? "warn" : ""),
          el("span", "ch-mono", `${f.targetKind}:${f.targetName}`),
          el("span", "", f.message)
        );
        const loc = f.line ? `${f.file}:${f.line}` : f.file;
        l.append(title, el("div", "ch-row-m", `${loc} — ${f.excerpt}`));
        row.append(l);
        list.append(row);
      }
      card.append(list);
      if (findings.length > 20) {
        card.append(el("p", "ch-note", t("+{n} more", { n: findings.length - 20 })));
      }
      frag.append(card);
    }

    // 3. Filter & action bar
    const fBar = el("div", "ch-sec-head");
    fBar.append(
      segs([
        ["all", `${t("All")} (${items.length})`],
        ["session", t("Sessions")],
        ["memory", t("Memory")],
        ["skill", t("Skills")],
        ["instruction", t("Instructions")],
        ["tool", t("Harness tools")],
      ], kindFilter, (v) => { kindFilter = v; hub.loadActive(); })
    );

    const shown = items.filter((x) => kindFilter === "all" || x.assetKind === kindFilter);
    const actRight = el("div", "ch-row-r");

    const applyBtn = hub.btn("", "pri", () => hub.busy(applyBtn, async () => {
      const picked = shown.filter((x) => selected.has(x.id));
      if (!picked.length) return;
      const revCount = picked.filter((x) => x.canUndo).length;
      const irrevCount = picked.length - revCount;
      const ok = await confirmAction(
        irrevCount > 0 ? t("Apply irreversible cleanup?") : t("Apply selected cleanup?"),
        irrevCount > 0
          ? t("Selected: {rev} reversible, {irrev} irreversible. Irreversible deletions cannot be undone.", { rev: revCount, irrev: irrevCount })
          : t("Selected: {rev} reversible, 0 irreversible. You can undo this run from this page.", { rev: revCount }),
        t("Clean selected")
      );
      if (!ok) return;
      try {
        await api("context/clean/apply", { ids: picked.map((x) => x.id) });
        selected.clear();
        cachedData = null;
        status?.(t("Selected cleanup items processed"), "ok");
        if (!opts?.stale?.() && hub.isActive()) hub.loadActive({ force: true });
      } catch (e) {
        status?.(e.message, "err");
      }
    }));

    const refreshBtn = () => {
      const picked = shown.filter((x) => selected.has(x.id));
      const n = picked.length;
      const hasIrrev = picked.some((x) => !x.canUndo);
      applyBtn.textContent = n ? `${t("Clean selected")} (${n})` : t("Select safe items to clean");
      applyBtn.disabled = n === 0;
      applyBtn.classList.toggle("danger", hasIrrev);
    };

    actRight.append(
      hub.btn(t("Select all low-risk"), "", () => {
        for (const it of shown) {
          if (it.canAutoApply && it.risk === "low" && it.canUndo !== false) selected.add(it.id);
        }
        hub.loadActive();
      })
    );
    const activeUndo = undos.find((u) => !u.undone);
    if (activeUndo) {
      const undoBtn = hub.btn(t("Undo last cleanup"), "", () => hub.busy(undoBtn, async () => {
        try {
          await api("context/clean/undo", { id: activeUndo.id });
          cachedData = null;
          status?.(t("Cleanup reverted"), "ok");
          if (!opts?.stale?.() && hub.isActive()) hub.loadActive({ force: true });
        } catch (e) { status?.(e.message, "err"); }
      }));
      actRight.append(undoBtn);
    }
    actRight.append(applyBtn);
    fBar.append(actRight);
    frag.append(fBar);

    // 4. Dry-run list
    if (!shown.length) {
      frag.append(el("div", "ch-empty", t("Everything looks clean in this category.")));
    } else {
      const list = el("div", "ch-list");
      for (const it of shown) {
        const row = el("label", "ch-row" + (selected.has(it.id) ? " checked" : ""));
        const cb = el("input", "ch-check");
        cb.type = "checkbox";
        cb.checked = selected.has(it.id);
        cb.disabled = !it.canAutoApply;
        cb.onchange = () => {
          if (cb.checked) selected.add(it.id);
          else selected.delete(it.id);
          row.classList.toggle("checked", cb.checked);
          refreshBtn();
        };

        const l = el("div", "ch-row-l");
        const title = el("div", "ch-row-t");
        const riskTone = it.risk === "high" ? "bad" : it.risk === "medium" ? "warn" : "good";
        title.append(
          hub.tag(assetKindLabel(it.assetKind), "accent"),
          hub.tag(levelLabel(it.risk), riskTone),
          el("span", "", it.title),
          it.canUndo
            ? hub.tag(t("Reversible"), "")
            : (it.canAutoApply ? hub.tag(t("Irreversible"), "bad") : hub.tag(t("Advisory"), "warn"))
        );
        l.append(title, el("div", "ch-row-m", it.reason));
        row.append(cb, l);
        list.append(row);
      }
      frag.append(list);
    }

    refreshBtn();
    body.replaceChildren(frag);
  };
})();
