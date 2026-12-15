// Context Hub › Organize: asynchronous session distillation, bucketed Dream
// tidying with one-click Undo, and cross-asset promotion pipeline.
(() => {
  const hub = window.ContextHub;
  if (!hub) return;

  let pollTimer = 0;
  hub.registerLeave?.(() => { clearTimeout(pollTimer); pollTimer = 0; });

  hub.renderers.organize = async function renderOrganize(body, acts, opts) {
    clearTimeout(pollTimer);
    acts.replaceChildren(
      hub.btn(t("Refresh"), "", () => hub.loadActive())
    );

    const data = await api("context/organize");
    if (opts?.stale?.()) return;
    const cfg = data.config || {};
    const distill = data.distill || {};
    const promos = data.promotions || [];
    const undos = data.undo || [];
    const models = data.models || [];

    const frag = document.createDocumentFragment();

    // 1. Session Distillation card
    const dCard = el("div", "ch-card");
    const dHead = el("div", "ch-sec-head");
    const dTitle = el("div", "ch-row-t");
    dTitle.append(
      el("span", "ch-sec-title", t("Session distillation")),
      distill.running ? hub.tag(`${t("Running")} ${distill.done || 0}/${distill.total || 0}`, "accent") : hub.tag(t("4-way adjudication"), "")
    );
    dHead.append(dTitle);
    dCard.append(
      dHead,
      el("p", "ch-note", t("Quiet finished sessions are read via Moepie's local gateway: duplicates are skipped, low-risk items are added or evolved, and conflicts with fixed or high-weight memories go to the Conflict inbox."))
    );

    const dCtrls = el("div", "ch-controls");
    let pickedModel = cfg.distillModel || "";
    let pickedDays = cfg.distillDays || 7;
    const savePrefs = async () => {
      try {
        cfg.distillModel = pickedModel;
        cfg.distillDays = pickedDays;
        await api("context/hub/config", cfg);
      } catch (e) {
        status?.(e.message, "err");
      }
    };

    const modelOpts = [{ v: "", name: `${t("Auto")} (${data.autoModel || t("not set")})` }]
      .concat(models.map((m) => ({ v: m, name: m })));
    const modelMenu = magpie.ui.menu(modelOpts, pickedModel, "Model", (v) => {
      pickedModel = v;
      savePrefs();
    });

    const rangeOpts = [
      { v: 7, name: t("7 days") },
      { v: 30, name: t("30 days") },
      { v: 90, name: t("90 days") },
      { v: -1, name: t("All") },
    ];
    const rangeMenu = magpie.ui.menu(rangeOpts, pickedDays, "Session distillation", (v) => {
      pickedDays = Number(v);
      savePrefs();
    });

    dCtrls.append(modelMenu, rangeMenu);
    if (distill.running) {
      dCtrls.append(hub.btn(t("Stop"), "danger", async () => {
        try {
          await api("context/organize/distill/stop", {});
          hub.loadActive();
        } catch (e) { status?.(e.message, "err"); }
      }));
      pollTimer = setTimeout(() => {
        if (hub.tab === "organize") hub.loadActive({ quiet: true });
      }, 2000);
    } else {
      dCtrls.append(hub.btn(t("Distill now"), "pri", async () => {
        try {
          const res = await api("context/organize/distill", {
            days: pickedDays,
            model: pickedModel,
          });
          if (!res.started) {
            status?.(t("No quiet unfinished sessions need distillation right now"), "ok");
          } else {
            status?.(`${t("Distilling sessions")}: ${res.queued}`, "ok");
          }
          hub.loadActive();
        } catch (e) { status?.(e.message, "err"); }
      }));
    }
    dCard.append(dCtrls);

    if (distill.lastRun) {
      const lr = distill.lastRun;
      const summary = el("div", "ch-row-m",
        `${t("Last run")}: ${t("Scanned")} ${lr.scanned || 0} · +${lr.added || 0} ${t("Added")} · ` +
        `${lr.evolved || 0} ${t("Evolved")} · ${lr.conflicts || 0} ${t("Conflicts")} · ${lr.skipped || 0} ${t("Skipped")}` +
        (lr.lastError ? ` · ${lr.lastError}` : "")
      );
      dCard.append(summary);
    }
    frag.append(dCard);

    // 2. Bucketed Dream Tidying card
    const drCard = el("div", "ch-card");
    const drHead = el("div", "ch-sec-head");
    drHead.append(
      el("span", "ch-sec-title", t("Bucketed memory tidy (Dream)")),
      data.dreaming ? hub.tag(t("Running"), "accent") : hub.tag(t("Protects user-fixed items"), "good")
    );
    drCard.append(
      drHead,
      el("p", "ch-note", t("Groups overlapping memories per space before consolidation to avoid O(N²) scans. User-edited and pinned memories are never overwritten, and every tidy run can be undone in one click."))
    );

    const drCtrls = el("div", "ch-controls");
    drCtrls.append(
      hub.btn(t("Tidy exact duplicates"), "pri", async () => {
        try {
          const res = await api("context/organize/dream", { useModel: false });
          status?.(`${t("Tidy complete")}: ${res.merged || 0} ${t("merged")}, ${res.archived || 0} ${t("archived")}`, "ok");
          hub.loadActive();
        } catch (e) { status?.(e.message, "err"); }
      }),
      hub.btn(t("Tidy with model"), "", async () => {
        try {
          const res = await api("context/organize/dream", { useModel: true, model: pickedModel });
          if (res.errors?.length) {
            status?.(res.errors[0], "err");
          } else {
            status?.(`${t("Tidy complete")}: ${res.merged || 0} ${t("merged")}, ${res.archived || 0} ${t("archived")}`, "ok");
          }
          hub.loadActive();
        } catch (e) { status?.(e.message, "err"); }
      })
    );
    const activeUndo = undos.find((u) => !u.undone);
    if (activeUndo) {
      drCtrls.append(hub.btn(`${t("Undo last tidy")} (${activeUndo.title})`, "", async () => {
        try {
          await api("context/organize/dream/undo", { id: activeUndo.id });
          status?.(t("Tidy undone"), "ok");
          hub.loadActive();
        } catch (e) { status?.(e.message, "err"); }
      }));
    }
    drCard.append(drCtrls);
    frag.append(drCard);

    // 3. Cross-asset promotion pipeline
    const pSec = el("div", "ch-sec");
    pSec.append(
      el("span", "ch-sec-title", t("Cross-asset promotions")),
      el("p", "ch-note", t("Elevate mature patterns across layers: repeated project memories to global, high-weight rules to shared preset instructions, and frequently recalled procedures to reusable skills."))
    );
    if (!promos.length) {
      pSec.append(el("div", "ch-empty", t("No cross-asset promotion suggestions yet.")));
    } else {
      const list = el("div", "ch-list");
      for (const p of promos) {
        const row = el("div", "ch-row");
        const l = el("div", "ch-row-l");
        const title = el("div", "ch-row-t");
        const kindLabel = p.kind === "to_skill" ? t("To Skill") : p.kind === "to_instruction" ? t("To Instruction") : t("To Global");
        title.append(hub.tag(kindLabel, "accent"), el("span", "", p.title));
        l.append(title, el("div", "ch-row-m", p.reason));
        if (p.preview) {
          const det = el("details");
          det.append(el("summary", "ch-note", t("Preview draft")), el("pre", "ch-pre", p.preview));
          l.append(det);
        }
        const r = el("div", "ch-row-r");
        r.append(hub.btn(t("Promote"), "pri", async () => {
          try {
            await api("context/organize/promote", {
              kind: p.kind,
              memoryIds: p.memoryIds,
              skillName: p.suggestedAs || "",
            });
            status?.(t("Promotion applied"), "ok");
            hub.loadActive();
          } catch (e) { status?.(e.message, "err"); }
        }));
        row.append(l, r);
        list.append(row);
      }
      pSec.append(list);
    }
    frag.append(pSec);

    body.replaceChildren(frag);
  };
})();
