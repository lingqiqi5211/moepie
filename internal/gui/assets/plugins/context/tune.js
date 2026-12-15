// Context Hub › Tune: optional Harness Tools recommendations (opt-in checkboxes
// with live savings preview & one-click Undo), fixed Prompt Diet findings, and
// real-call compaction/TTL replay advice.
(() => {
  const hub = window.ContextHub;
  if (!hub) return;

  let harnessFilter = "all"; // all | native | router
  const selected = new Set();
  let cachedData = null;
  let cachedDays = 0;
  hub.registerLeave?.(() => { cachedData = null; cachedDays = 0; });

  const KNOBS = {
    compact: "Auto-compact",
    cache_ttl: "Prompt cache · main conversation",
    subagent_cache_ttl: "Prompt cache · subagents",
  };
  const ttlName = (v) => v === "1h" ? t("1 hour") : v === "5m" ? t("5 min") : v || "—";
  const DIET_KIND_NAMES = {
    baseline: "Fixed baseline",
    instruction: "Instruction",
    skill: "Skill",
    tools: "Tools",
  };
  const dietKindLabel = (k) => t(DIET_KIND_NAMES[k] || k || "");

  hub.renderers.tune = async function renderTune(body, acts, opts) {
    const rangeSeg = segs(
      [[1, t("Today")], [7, t("7 days")], [30, t("30 days")]],
      hub.days,
      (d) => {
        hub.days = Number(d);
        cachedData = null;
        cachedDays = 0;
        try { localStorage.setItem("magpie.contextHubDays", String(hub.days)); } catch {}
        hub.loadActive();
      }
    );
    acts.replaceChildren(rangeSeg);

    let data = cachedDays === hub.days ? cachedData : null;
    if (!data || opts?.force) {
      if (!data) {
        body.replaceChildren(el("div", "ch-empty", t("Analyzing prompt overhead and harness tools…")));
      }
      data = await api(`context/tune?days=${hub.days}`);
      if (opts?.stale?.()) return;
      cachedData = data;
      cachedDays = hub.days;
    }
    const tools = data.tools || [];
    const diet = data.diet || [];
    const replay = data.replay || { agents: [] };
    const undos = data.undo || [];

    // Drop stale selections not in current recommendation list.
    const validIDs = new Set(tools.filter((x) => x.supportLevel === "auto").map((x) => x.id));
    for (const id of [...selected]) {
      if (!validIDs.has(id)) selected.delete(id);
    }

    const frag = document.createDocumentFragment();

    // 1. Optional Harness Tools Recommendations card
    const tCard = el("div", "ch-card");
    const tHead = el("div", "ch-sec-head");
    const tLeft = el("div", "ch-row-t");
    tLeft.append(
      el("span", "ch-sec-title", t("Optional harness tools adjustments")),
      hub.tag(t("Opt-in only"), "accent")
    );
    const toggleBtn = hub.btn(
      data.toolTuneOn ? t("Disable tool recommendations") : t("Enable tool recommendations"),
      "",
      () => hub.busy(toggleBtn, async () => {
        try {
          const cfg = await api("context/hub/config");
          cfg.toolTuneOn = !data.toolTuneOn;
          await api("context/hub/config", cfg);
          cachedData = null;
          if (!opts?.stale?.() && hub.isActive()) hub.loadActive({ force: true });
        } catch (e) { status?.(e.message, "err"); }
      })
    );
    tHead.append(tLeft, toggleBtn);
    tCard.append(
      tHead,
      el("p", "ch-note", t("Moepie never disables tools automatically. Review evidence-backed recommendations per harness, tick only what you want, and undo any applied change in one click without touching your manual settings."))
    );

    if (!data.toolTuneOn) {
      tCard.append(el("div", "ch-empty", t("Optional harness tools recommendations are switched off.")));
    } else {
      const fBar = el("div", "ch-sec-head");
      fBar.append(
        segs([
          ["all", t("All harnesses")],
          ["native", t("Per-tool native")],
          ["router", t("Router & compressors")],
        ], harnessFilter, (v) => { harnessFilter = v; hub.loadActive(); })
      );

      const shownTools = tools.filter((x) => harnessFilter === "all" || x.harness === harnessFilter);
      const calcSave = () => {
        let count = 0, tok = 0;
        for (const x of shownTools) {
          if (selected.has(x.id)) {
            count++;
            tok += x.estimatedSaveTokens || 0;
          }
        }
        return { count, tok };
      };

      const summaryNode = el("span", "ch-note");
      const applyBtn = hub.btn("", "pri", () => hub.busy(applyBtn, async () => {
        const ids = shownTools.filter((x) => selected.has(x.id)).map((x) => x.id);
        if (!ids.length) return;
        try {
          await api("context/tune/apply", { days: hub.days, ids });
          selected.clear();
          cachedData = null;
          status?.(t("Selected tool adjustments applied"), "ok");
          if (!opts?.stale?.() && hub.isActive()) hub.loadActive({ force: true });
        } catch (e) {
          status?.(e.message, "err");
        }
      }));

      const refreshBar = () => {
        const { count, tok } = calcSave();
        summaryNode.textContent = `${t("Selected")}: ${count} · ${t("Est. first-turn saving")}: -${hub.fmtK(tok)} tokens`;
        applyBtn.textContent = count ? `${t("Apply selected")} (${count})` : t("Select adjustments to apply");
        applyBtn.disabled = count === 0;
      };

      tCard.append(fBar);

      const activeUndo = undos.find((u) => !u.undone);
      const makeUndoBtn = () => {
        if (!activeUndo) return null;
        const uBtn = hub.btn(`${t("Undo last adjustment")}`, "", () => hub.busy(uBtn, async () => {
          try {
            await api("context/tune/undo", { id: activeUndo.id, days: hub.days });
            cachedData = null;
            status?.(t("Tool adjustment reverted"), "ok");
            if (!opts?.stale?.() && hub.isActive()) hub.loadActive({ force: true });
          } catch (e) { status?.(e.message, "err"); }
        }));
        return uBtn;
      };

      if (!shownTools.length) {
        tCard.append(el("div", "ch-empty", t("No harness tool adjustments recommended for this range.")));
        const uBtn = makeUndoBtn();
        if (uBtn) {
          const footBar = el("div", "ch-sec-head");
          const footRight = el("div", "ch-row-r");
          footRight.append(uBtn);
          footBar.append(el("span"), footRight);
          tCard.append(footBar);
        }
      } else {
        const list = el("div", "ch-list");
        for (const rec of shownTools) {
          const row = el("label", "ch-row" + (selected.has(rec.id) ? " checked" : ""));
          const cb = el("input", "ch-check");
          cb.type = "checkbox";
          cb.checked = selected.has(rec.id);
          cb.disabled = rec.supportLevel !== "auto";
          cb.onchange = () => {
            if (cb.checked) selected.add(rec.id);
            else selected.delete(rec.id);
            row.classList.toggle("checked", cb.checked);
            refreshBar();
          };

          const l = el("div", "ch-row-l");
          const title = el("div", "ch-row-t");
          title.append(
            el("span", "", rec.title),
            rec.supportLevel === "auto" ? hub.tag(t("Auto apply + Undo"), "good") : hub.tag(t("Advisory"), "warn"),
            rec.estimatedSaveTokens ? hub.tag(`-${hub.fmtK(rec.estimatedSaveTokens)} / turn`, "accent") : el("span")
          );
          const meta = el("div", "ch-row-m", rec.evidence);
          l.append(title, meta);
          if (rec.harnessLabel || rec.tools?.length) {
            const foot = el("div", "ch-row-m");
            if (rec.harnessLabel) foot.append(el("span", "ch-mono", rec.harnessLabel), " ");
            if (rec.tools?.length) foot.append(el("span", "", rec.tools.slice(0, 6).join(", ")));
            l.append(foot);
          }

          row.append(cb, l);
          list.append(row);
        }
        tCard.append(list);

        const footBar = el("div", "ch-sec-head");
        const footRight = el("div", "ch-row-r");
        const uBtn = makeUndoBtn();
        if (uBtn) footRight.append(uBtn);
        footRight.append(applyBtn);
        footBar.append(summaryNode, footRight);
        tCard.append(footBar);
        refreshBar();
      }
    }
    frag.append(tCard);

    // 2. Fixed Prompt Diet findings
    const dSec = el("div", "ch-sec");
    dSec.append(el("span", "ch-sec-title", t("Fixed prompt diet")));
    if (!diet.length) {
      dSec.append(el("div", "ch-empty", t("Fixed prompt overhead looks lean in this range.")));
    } else {
      const list = el("div", "ch-list");
      for (const d of diet) {
        const row = el("div", "ch-row");
        const l = el("div", "ch-row-l");
        const title = el("div", "ch-row-t");
        title.append(
          hub.tag(dietKindLabel(d.assetKind), d.severity === "warn" ? "warn" : "accent"),
          el("span", "", d.title),
          hub.tag(`-${hub.fmtK(d.estimatedSaveTokens)} tokens`, "good")
        );
        l.append(title, el("div", "ch-row-m", `${d.reason} ${d.actionHint}`));
        row.append(l);
        list.append(row);
      }
      dSec.append(list);
    }
    frag.append(dSec);

    // 3. Compaction & Cache TTL replay advice (reusing /api/tune)
    const rSec = el("div", "ch-sec");
    rSec.append(el("span", "ch-sec-title", t("Compaction and cache TTL replay")));
    const rAgents = (replay.agents || []).filter((a) => (a.advice || []).length > 0);
    if (!rAgents.length) {
      rSec.append(el("div", "ch-empty", t("Not enough calls in this range to tune on")));
    } else {
      const list = el("div", "ch-list");
      for (const ag of rAgents) {
        for (const adv of ag.advice) {
          const row = el("div", "ch-row");
          const l = el("div", "ch-row-l");
          const set = adv.setting || {};
          const own = adv.own;
          const held = !!(set.locked || own);
          const metric = adv.compact || adv.ttl;
          const best = adv.compact ? adv.compact.best : (adv.ttl?.best || "");
          const pctSave = metric && metric.cost > 0 ? Math.max(0, (metric.cost - metric.low) / metric.cost) : 0;
          const title = el("div", "ch-row-t");
          const knobTitle = t(KNOBS[adv.knob] || adv.knob);
          title.append(
            el("span", "ch-mono", ag.agent),
            el("span", "", `${knobTitle}${adv.model ? " · " + adv.model : ""}`),
            pctSave >= 0.01 ? hub.tag(`-${hub.fmtPct(pctSave)}`, "good") : hub.tag(t("Already lean"), "")
          );
          const curVal = adv.compact ? hub.fmtK(adv.compact.current) : ttlName(adv.ttl?.current);
          const bestVal = adv.compact ? hub.fmtK(adv.compact.best) : ttlName(adv.ttl?.best);
          l.append(title, el("div", "ch-row-m", `${t("Current")}: ${curVal} → ${t("Recommended")}: ${bestVal}`));
          if (set.locked) {
            l.append(el("div", "ch-row-m", t("{name} is set and comes first", { name: set.locked })));
          } else if (own) {
            l.append(el("div", "ch-row-m", t("{model} compacts at its own {value}, which comes first", { model: own.model, value: hub.fmtK(own.value) })));
          }

          const r = el("div", "ch-row-r");
          if (set.ours) {
            const uBtn = hub.btn(t("Undo"), "", () => hub.busy(uBtn, async () => {
              try {
                await api("tune/undo", { agent: ag.agent, knob: adv.knob, model: adv.model || "" });
                cachedData = null;
                if (!opts?.stale?.() && hub.isActive()) hub.loadActive({ force: true });
              } catch (e) { status?.(e.message, "err"); }
            }));
            r.append(uBtn);
          }
          if (!held && pctSave >= 0.01 && String(set.value) !== String(best)) {
            const val = String(best);
            const aBtn = hub.btn(t("Apply"), "pri", () => hub.busy(aBtn, async () => {
              try {
                await api("tune/apply", { agent: ag.agent, knob: adv.knob, model: adv.model || "", value: val });
                cachedData = null;
                if (!opts?.stale?.() && hub.isActive()) hub.loadActive({ force: true });
              } catch (e) { status?.(e.message, "err"); }
            }));
            r.append(aBtn);
          }
          row.append(l, r);
          list.append(row);
        }
      }
      rSec.append(list);
    }
    frag.append(rSec);

    body.replaceChildren(frag);
  };
})();
