// Context Hub › Review: periodic prompt breakdown, agent health signals,
// anomalous session clustering, cross-asset effectiveness, and Markdown export.
(() => {
  const hub = window.ContextHub;
  if (!hub) return;

  let agentFilter = "";
  let assetTab = "tools"; // tools | skills | instructions
  let anomalyFilter = "all"; // all | anomaly | pending
  let exportMd = "";

  const REASON_LABEL = {
    giant: ["Giant window", "warn"],
    compact_loop: ["Compact loop", "bad"],
    error_loop: ["Error loop", "bad"],
    results_bloat: ["Results bloat", "warn"],
    distill_pending: ["Pending distill", "accent"],
  };

  hub.renderers.review = async function renderReview(body, acts, opts) {
    // Range selector + export button in header actions.
    const rangeSeg = segs(
      [[1, t("Today")], [7, t("7 days")], [30, t("30 days")]],
      hub.days,
      (d) => {
        hub.days = Number(d);
        try { localStorage.setItem("magpie.contextHubDays", String(hub.days)); } catch {}
        hub.loadActive();
      }
    );
    const expBtn = hub.btn(t("Export review"), "pri", async () => {
      expBtn.disabled = true;
      try {
        const res = await api("context/review/export", { days: hub.days, agent: agentFilter });
        exportMd = res.markdown || "";
        hub.loadActive();
      } catch (e) {
        status?.(e.message, "err");
      } finally {
        expBtn.disabled = false;
      }
    });
    acts.replaceChildren(rangeSeg, expBtn);

    body.replaceChildren(el("div", "ch-empty", t("Reading context and session history…")));
    const q = `context/review?days=${hub.days}` + (agentFilter ? `&agent=${encodeURIComponent(agentFilter)}` : "");
    const rep = await api(q);
    if (opts?.stale?.()) return;

    const frag = document.createDocumentFragment();

    // 1. Exported Markdown preview card when generated.
    if (exportMd) {
      const card = el("div", "ch-card");
      const top = el("div", "ch-sec-head");
      top.append(
        el("span", "ch-sec-title", t("Periodic review report")),
        el("div", "ch-row-r")
      );
      top.lastChild.append(
        hub.btn(t("Copy Markdown"), "pri", () => {
          const p = navigator.clipboard?.writeText?.(exportMd);
          if (p && typeof p.then === "function") {
            p.then(() => status?.(t("Review report copied"), "ok"), (e) => status?.(e?.message || String(e), "err"));
          } else {
            status?.(t("Review report copied"), "ok");
          }
        }),
        hub.btn(t("Close"), "", () => { exportMd = ""; hub.loadActive(); })
      );
      card.append(top, el("pre", "ch-pre", exportMd));
      frag.append(card);
    }

    // 2. Top KPIs
    const s = rep.summary || {};
    const kpis = el("div", "ch-kpis");
    const addKPI = (label, val, sub) => {
      const k = el("div", "ch-kpi");
      k.append(el("div", "ch-kpi-l", label), el("div", "ch-kpi-v", val), el("div", "ch-kpi-s", sub));
      kpis.append(k);
    };
    addKPI(t("Sessions in range"), String(s.sessions || 0), `${s.gatewayRequests || 0} ${t("gateway requests")}`);
    addKPI(t("Average cache hit"), hub.fmtPct(s.cacheHitRate), `${t("Fixed baseline")}: ${hub.fmtPct(s.baselineShare)}`);
    addKPI(t("Compacts & errors"), `${s.compacts || 0} / ${s.errors || 0}`, `${s.anomalyCount || 0} ${t("flagged sessions")}`);
    addKPI(t("Pending distill"), String(s.pendingDistill || 0), t("Quiet sessions ready to learn from"));
    frag.append(kpis);

    // 3. Prompt 7-part composition
    const parts = rep.parts || [];
    const totalAvg = parts.reduce((acc, p) => acc + (p.avgTokens || 0), 0);
    if (totalAvg > 0) {
      const card = el("div", "ch-card");
      card.append(el("span", "ch-sec-title", t("Prompt window breakdown")));
      const bar = el("div", "ch-bar");
      const leg = el("div", "ch-legend");
      for (const p of parts) {
        if (!p.share || p.share <= 0) continue;
        const seg = el("div");
        seg.style.width = Math.max(1, p.share * 100) + "%";
        seg.style.background = hub.PART_COLORS[p.kind] || "var(--muted)";
        seg.title = `${p.kind}: ${hub.fmtK(p.avgTokens)} (${hub.fmtPct(p.share)})`;
        bar.append(seg);

        const sp = el("span");
        const dot = el("i", "ch-dot");
        dot.style.background = hub.PART_COLORS[p.kind] || "var(--muted)";
        sp.append(dot, `${p.kind} ${hub.fmtK(p.avgTokens)} (${hub.fmtPct(p.share)})`);
        leg.append(sp);
      }
      card.append(bar, leg);
      frag.append(card);
    }

    // 4. Agent health signals
    const signals = rep.signals || [];
    if (signals.length) {
      const sec = el("div", "ch-sec");
      const sh = el("div", "ch-sec-head");
      sh.append(el("span", "ch-sec-title", t("Agent health signals")));
      if (signals.length > 1 || agentFilter) {
        const opts = [["", t("All")]].concat(signals.map((x) => [x.agent, x.agent]));
        sh.append(segs(opts, agentFilter, (v) => { agentFilter = v; hub.loadActive(); }));
      }
      sec.append(sh);
      const list = el("div", "ch-list");
      for (const sig of signals) {
        const row = el("div", "ch-row");
        const l = el("div", "ch-row-l");
        const tone = sig.score >= 80 ? "good" : sig.score >= 55 ? "warn" : "bad";
        const title = el("div", "ch-row-t");
        title.append(el("span", "", sig.agent), hub.tag(`${sig.score}/100`, tone));
        if (sig.heavyTools?.length) {
          title.append(hub.tag(`${t("Heavy tools")}: ${sig.heavyTools.slice(0, 2).join(", ")}`, "warn"));
        }
        const meta = el("div", "ch-row-m",
          `${sig.sessions} ${t("sessions")} · P90 ${hub.fmtK(sig.windowPeakP90)}/${hub.fmtK(sig.window)} · ` +
          `${t("Fixed baseline")} ${hub.fmtK(sig.baselineTokens)} (${hub.fmtPct(sig.baselineShare)}) · ` +
          `${t("Cache")} ${hub.fmtPct(sig.cacheHitRate)} · ${t("Errors")} ${hub.fmtPct(sig.errorRate)}`
        );
        l.append(title, meta);
        row.append(l);
        list.append(row);
      }
      sec.append(list);
      frag.append(sec);
    }

    // 5. Anomalous & distill-pending sessions
    const anomSec = el("div", "ch-sec");
    const anomHead = el("div", "ch-sec-head");
    anomHead.append(
      el("span", "ch-sec-title", t("Session anomalies and distillation queue")),
      segs([
        ["all", t("All")],
        ["anomaly", t("Flagged only")],
        ["pending", t("Pending distill")],
      ], anomalyFilter, (v) => { anomalyFilter = v; hub.loadActive(); })
    );
    anomSec.append(anomHead);

    const anomalies = (rep.anomalies || []).filter((a) => {
      if (anomalyFilter === "pending") return a.distillStatus === "pending";
      if (anomalyFilter === "anomaly") return (a.reasons || []).some((r) => r !== "distill_pending");
      return true;
    });
    if (!anomalies.length) {
      anomSec.append(el("div", "ch-empty", t("No anomalous or pending sessions in this range.")));
    } else {
      const list = el("div", "ch-list");
      for (const a of anomalies.slice(0, 30)) {
        const row = el("div", "ch-row");
        const l = el("div", "ch-row-l");
        const title = el("div", "ch-row-t");
        title.append(el("span", "ch-mono", a.agent), el("span", "", a.title || a.sessionId));
        for (const r of (a.reasons || [])) {
          const [lbl, tone] = REASON_LABEL[r] || [r, ""];
          title.append(hub.tag(t(lbl), tone));
        }
        if (a.memoriesCount > 0) {
          title.append(hub.tag(`+${a.memoriesCount} ${t("memories")}`, "good"));
        }
        const meta = el("div", "ch-row-m",
          `${t("Peak")} ${hub.fmtK(a.peakTokens)}/${hub.fmtK(a.window)} (${hub.fmtPct(a.peakFill)}) · ` +
          `${a.compacts} ${t("compacts")} · ${a.errors} ${t("errors")}` +
          (a.cwd ? ` · ${a.cwd}` : "")
        );
        l.append(title, meta);
        const r = el("div", "ch-row-r");
        if (a.distillStatus === "pending") {
          r.append(hub.btn(t("Distill session"), "", async () => {
            try {
              await api("context/organize/distill", { sessionRef: `${a.agent}:${a.sessionId}` });
              status?.(t("Distillation started for this session"), "ok");
              hub.setTab("organize");
            } catch (e) {
              status?.(e.message, "err");
            }
          }));
        }
        row.append(l, r);
        list.append(row);
      }
      anomSec.append(list);
    }
    frag.append(anomSec);

    // 6. Cross-asset effectiveness table (Tools / Skills / Instructions)
    const assetSec = el("div", "ch-sec");
    const assetHead = el("div", "ch-sec-head");
    assetHead.append(
      el("span", "ch-sec-title", t("Cross-asset footprint")),
      segs([
        ["tools", t("Harness tools")],
        ["skills", t("Skills")],
        ["instructions", t("Instructions")],
      ], assetTab, (v) => { assetTab = v; hub.loadActive(); })
    );
    assetSec.append(assetHead);

    const assets = rep.assets || {};
    if (assetTab === "tools") {
      const rows = assets.tools || [];
      if (!rows.length) {
        assetSec.append(el("div", "ch-empty", t("No harness tool exposures captured in this range.")));
      } else {
        const wrap = el("div", "ch-tbl-wrap");
        const tbl = el("table", "ch-tbl");
        tbl.innerHTML = `<thead><tr><th>${t("Agent")}</th><th>${t("Tool / Server")}</th><th class="num">${t("Def tokens")}</th><th class="num">${t("Exposures")}</th><th class="num">${t("Result calls")}</th><th class="num">${t("Result tokens")}</th><th>${t("Signals")}</th></tr></thead>`;
        const tb = el("tbody");
        for (const x of rows.slice(0, 40)) {
          const tr = el("tr");
          tr.append(
            el("td", "", x.agent),
            el("td", "", x.name),
            el("td", "num", hub.fmtK(x.avgDefTokens)),
            el("td", "num", String(x.exposures)),
            el("td", "num", String(x.resultCalls)),
            el("td", "num", hub.fmtK(x.resultTokens))
          );
          const tdSig = el("td");
          if (x.idleExposure) tdSig.append(hub.tag(t("Unused"), "warn"), " ");
          if (x.heavyResults) tdSig.append(hub.tag(t("Heavy output"), "bad"));
          tr.append(tdSig);
          tb.append(tr);
        }
        tbl.append(tb);
        wrap.append(tbl);
        assetSec.append(wrap);
      }
    } else if (assetTab === "skills") {
      const rows = assets.skills || [];
      if (!rows.length) {
        assetSec.append(el("div", "ch-empty", t("No skills registered in Library.")));
      } else {
        const wrap = el("div", "ch-tbl-wrap");
        const tbl = el("table", "ch-tbl");
        tbl.innerHTML = `<thead><tr><th>${t("Skill")}</th><th class="num">${t("Catalog tokens")}</th><th class="num">${t("Agents")}</th><th class="num">${t("Hits")}</th><th>${t("Signals")}</th></tr></thead>`;
        const tb = el("tbody");
        for (const x of rows.slice(0, 60)) {
          const tr = el("tr");
          tr.append(
            el("td", "", x.name),
            el("td", "num", hub.fmtK(x.estTokens)),
            el("td", "num", String((x.agents || []).length)),
            el("td", "num", String(x.hits || 0))
          );
          const tdSig = el("td");
          for (const f of (x.flags || [])) {
            const tone = f === "missing" || f === "gone" ? "bad" : "warn";
            tdSig.append(hub.tag(f, tone), " ");
          }
          tr.append(tdSig);
          tb.append(tr);
        }
        tbl.append(tb);
        wrap.append(tbl);
        assetSec.append(wrap);
      }
    } else {
      const rows = assets.instructions || [];
      if (!rows.length) {
        assetSec.append(el("div", "ch-empty", t("No preset instructions found.")));
      } else {
        const wrap = el("div", "ch-tbl-wrap");
        const tbl = el("table", "ch-tbl");
        tbl.innerHTML = `<thead><tr><th>${t("Instruction")}</th><th>${t("Source")}</th><th class="num">${t("Est. tokens")}</th><th>${t("Signals")}</th></tr></thead>`;
        const tb = el("tbody");
        for (const x of rows) {
          const tr = el("tr");
          tr.append(
            el("td", "", x.name),
            el("td", "", x.source || ""),
            el("td", "num", hub.fmtK(x.estTokens))
          );
          const tdSig = el("td");
          for (const f of (x.flags || [])) tdSig.append(hub.tag(f, "warn"), " ");
          tr.append(tdSig);
          tb.append(tr);
        }
        tbl.append(tb);
        wrap.append(tbl);
        assetSec.append(wrap);
      }
    }
    frag.append(assetSec);

    body.replaceChildren(frag);
  };
})();
