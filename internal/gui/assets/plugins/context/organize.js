// Context Hub › Organize: asynchronous session distillation, bucketed Dream
// tidying with one-click Undo, and cross-asset promotion pipeline.
(() => {
  const hub = window.ContextHub;
  if (!hub) return;

  let pollTimer = 0;
  let lastDistillRunning = null;
  let lastUndoId = "";
  let pickedModel = "";
  let pickedDays = 7;
  let dreamBusy = false;

  const stopPoll = () => {
    clearTimeout(pollTimer);
    pollTimer = 0;
  };
  hub.registerLeave?.(() => {
    stopPoll();
    lastDistillRunning = null;
    lastUndoId = "";
  });

  function schedulePoll(active) {
    stopPoll();
    if (!active || !hub.isActive() || hub.tab !== "organize") return;
    pollTimer = setTimeout(() => {
      if (hub.isActive() && hub.tab === "organize") {
        hub.loadActive({ quiet: true });
      }
    }, 2000);
  }

  function formatLastRun(lr) {
    if (!lr) return "";
    return `${t("Last run")}: ${t("Scanned")} ${lr.scanned || 0} · +${lr.added || 0} ${t("Added")} · ` +
      `${lr.evolved || 0} ${t("Evolved")} · ${lr.conflicts || 0} ${t("Conflicts")} · ${lr.skipped || 0} ${t("Skipped")}` +
      (lr.lastError ? ` · ${lr.lastError}` : "");
  }

  function makeDistillAction(running) {
    if (running) {
      const stopBtn = hub.btn(t("Stop"), "danger", () => hub.busy(stopBtn, async () => {
        try {
          await api("context/organize/distill/stop", {});
          if (hub.isActive()) hub.loadActive();
        } catch (e) { status?.(e.message, "err"); }
      }));
      return stopBtn;
    }
    const startBtn = hub.btn(t("Distill now"), "pri", () => hub.busy(startBtn, async () => {
      try {
        const res = await api("context/organize/distill", {
          days: pickedDays,
          model: pickedModel,
        });
        if (res?.started) {
          status?.(`${t("Distilling sessions")}: ${res.queued}`, "ok");
        } else if (res?.running) {
          status?.(t("Session distillation is already running"), "warn");
        } else {
          status?.(t("No quiet unfinished sessions need distillation right now"), "ok");
        }
        if (hub.isActive()) hub.loadActive();
      } catch (e) { status?.(e.message, "err"); }
    }));
    return startBtn;
  }

  function makeUndoButton(activeUndo) {
    if (!activeUndo) return null;
    const undoBtn = hub.btn(`${t("Undo last tidy")} (${activeUndo.title})`, "", () => hub.busy(undoBtn, async () => {
      try {
        await api("context/organize/dream/undo", { id: activeUndo.id });
        status?.(t("Tidy undone"), "ok");
        if (hub.isActive()) hub.loadActive();
      } catch (e) { status?.(e.message, "err"); }
    }));
    return undoBtn;
  }

  hub.renderers.organize = async function renderOrganize(body, acts, opts) {
    stopPoll();
    if (!opts?.quiet && acts) {
      const refBtn = hub.btn(t("Refresh"), "", () => hub.busy(refBtn, () => hub.loadActive()));
      acts.replaceChildren(refBtn);
    }

    const data = await api("context/organize");
    if (opts?.stale?.() || !hub.isActive()) return;
    const cfg = data.config || {};
    const distill = data.distill || {};
    const promos = data.promotions || [];
    const undos = data.undo || [];
    const models = data.models || [];
    const activeUndo = undos.find((u) => !u.undone) || null;
    const dreaming = !!data.dreaming;
    const running = !!distill.running;

    // Quiet poll: patch only distillation/dreaming status regions in place so open
    // <details> drafts, dropdowns, and keyboard focus remain untouched.
    if (opts?.quiet) {
      const dStatus = body.querySelector("#chDistillStatus");
      const dAction = body.querySelector("#chDistillAction");
      const dLast = body.querySelector("#chDistillLastRun");
      const drStatus = body.querySelector("#chDreamStatus");
      const drExact = body.querySelector("#chDreamExact");
      const drModel = body.querySelector("#chDreamModel");
      const drUndo = body.querySelector("#chDreamUndo");
      if (dStatus && dAction && dLast && drStatus && drExact && drModel && drUndo) {
        dStatus.replaceChildren(
          running ? hub.tag(`${t("Running")} ${distill.done || 0}/${distill.total || 0}`, "accent") : hub.tag(t("4-way adjudication"), "")
        );
        if (lastDistillRunning !== running) {
          dAction.replaceChildren(makeDistillAction(running));
          lastDistillRunning = running;
        }
        const lastTxt = formatLastRun(distill.lastRun);
        dLast.textContent = lastTxt;
        dLast.hidden = !lastTxt;

        drStatus.replaceChildren(
          dreaming ? hub.tag(t("Running"), "accent") : hub.tag(t("Protects user-fixed items"), "good")
        );
        drExact.disabled = dreaming || dreamBusy;
        drModel.disabled = dreaming || dreamBusy;

        const nextUndoId = activeUndo?.id || "";
        if (nextUndoId !== lastUndoId) {
          const uBtn = makeUndoButton(activeUndo);
          drUndo.replaceChildren(...(uBtn ? [uBtn] : []));
          lastUndoId = nextUndoId;
        }
        schedulePoll(running || dreaming);
        return;
      }
      if (acts && !acts.childElementCount) {
        const refBtn = hub.btn(t("Refresh"), "", () => hub.busy(refBtn, () => hub.loadActive()));
        acts.replaceChildren(refBtn);
      }
    }

    pickedModel = cfg.distillModel || "";
    pickedDays = cfg.distillDays || 7;
    lastDistillRunning = running;
    lastUndoId = activeUndo?.id || "";

    const frag = document.createDocumentFragment();

    // 1. Session Distillation card
    const dCard = el("div", "ch-card");
    const dHead = el("div", "ch-sec-head");
    const dTitle = el("div", "ch-row-t");
    const dStatus = el("span");
    dStatus.id = "chDistillStatus";
    dStatus.append(
      running ? hub.tag(`${t("Running")} ${distill.done || 0}/${distill.total || 0}`, "accent") : hub.tag(t("4-way adjudication"), "")
    );
    dTitle.append(
      el("span", "ch-sec-title", t("Session distillation")),
      dStatus
    );
    dHead.append(dTitle);
    dCard.append(
      dHead,
      el("p", "ch-note", t("Quiet finished sessions are read via Moepie's local gateway: duplicates are skipped, low-risk items are added or evolved, and conflicts with fixed or high-weight memories go to the Conflict inbox."))
    );

    const dCtrls = el("div", "ch-controls");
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

    const dAction = el("span");
    dAction.id = "chDistillAction";
    dAction.append(makeDistillAction(running));
    dCtrls.append(modelMenu, rangeMenu, dAction);
    dCard.append(dCtrls);

    const lastTxt = formatLastRun(distill.lastRun);
    const dLast = el("div", "ch-row-m", lastTxt);
    dLast.id = "chDistillLastRun";
    dLast.hidden = !lastTxt;
    dCard.append(dLast);
    frag.append(dCard);

    // 2. Bucketed Dream Tidying card
    const drCard = el("div", "ch-card");
    const drHead = el("div", "ch-sec-head");
    const drStatus = el("span");
    drStatus.id = "chDreamStatus";
    drStatus.append(
      dreaming ? hub.tag(t("Running"), "accent") : hub.tag(t("Protects user-fixed items"), "good")
    );
    drHead.append(
      el("span", "ch-sec-title", t("Bucketed memory tidy (Dream)")),
      drStatus
    );
    drCard.append(
      drHead,
      el("p", "ch-note", t("Groups overlapping memories per space before consolidation to avoid O(N²) scans. User-edited and pinned memories are never overwritten, and every tidy run can be undone in one click."))
    );

    const drCtrls = el("div", "ch-controls");
    const dreamExactBtn = hub.btn(t("Tidy exact duplicates"), "pri", () => hub.busy(dreamExactBtn, async () => {
      dreamBusy = true;
      dreamModelBtn.disabled = true;
      try {
        const res = await api("context/organize/dream", { useModel: false });
        status?.(`${t("Tidy complete")}: ${res.merged || 0} ${t("merged")}, ${res.archived || 0} ${t("archived")}`, "ok");
        if (hub.isActive()) hub.loadActive();
      } catch (e) { status?.(e.message, "err"); }
      finally {
        dreamBusy = false;
        dreamModelBtn.disabled = dreaming;
      }
    }));
    dreamExactBtn.id = "chDreamExact";
    dreamExactBtn.disabled = dreaming;

    const dreamModelBtn = hub.btn(t("Tidy with model"), "", () => hub.busy(dreamModelBtn, async () => {
      dreamBusy = true;
      dreamExactBtn.disabled = true;
      try {
        const res = await api("context/organize/dream", { useModel: true, model: pickedModel });
        if (res.errors?.length) {
          status?.(res.errors[0], "err");
        } else {
          status?.(`${t("Tidy complete")}: ${res.merged || 0} ${t("merged")}, ${res.archived || 0} ${t("archived")}`, "ok");
        }
        if (hub.isActive()) hub.loadActive();
      } catch (e) { status?.(e.message, "err"); }
      finally {
        dreamBusy = false;
        dreamExactBtn.disabled = dreaming;
      }
    }));
    dreamModelBtn.id = "chDreamModel";
    dreamModelBtn.disabled = dreaming;

    const drUndo = el("span");
    drUndo.id = "chDreamUndo";
    const uBtn = makeUndoButton(activeUndo);
    if (uBtn) drUndo.append(uBtn);

    drCtrls.append(dreamExactBtn, dreamModelBtn, drUndo);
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
        const promoBtn = hub.btn(t("Promote"), "pri", () => hub.busy(promoBtn, async () => {
          try {
            await api("context/organize/promote", {
              kind: p.kind,
              memoryIds: p.memoryIds,
              skillName: p.suggestedAs || "",
            });
            status?.(t("Promotion applied"), "ok");
            if (hub.isActive()) hub.loadActive();
          } catch (e) { status?.(e.message, "err"); }
        }));
        r.append(promoBtn);
        row.append(l, r);
        list.append(row);
      }
      pSec.append(list);
    }
    frag.append(pSec);

    body.replaceChildren(frag);
    schedulePoll(running || dreaming);
  };
})();
