// Task review is independent of gateway health and long-term memory writes.
(() => {
  const hub = window.ContextHub;

  const note = (s) => el("p", "ch-note", s);
  const title = (s) => el("h3", "ch-sec-title", s);
  const when = (at) => new Date(at * 1000).toLocaleString();
  const button = (label, fn, cls = "") => hub.btn(label, cls, fn);
  const names = {
    pending: "Check evidence", unknown: "Unknown", confirmed: "Confirmed deviation", excluded: "Excluded",
    intent: "Possible misunderstanding", ignored: "Constraint possibly ignored", quality: "Possible quality issue",
    missing: "Possible omission", addition: "Additional requirement", retry: "Retry",
    miss: "Missed my expectations", met: "Met my expectations", changed: "I changed the request",
    passed: "Passed", failed: "Acceptance failed", recovered: "Fixed by assistant", takeover: "I took over", abandoned: "Abandoned",
    debug: "Debugging", change: "Implementation", review: "Review", writing: "Writing", other: "Other",
  };
  const label = (v) => names[v] ? t(names[v]) : v;
  const fold = (name) => {
    const d = el("details", "ch-card ch-review-fold");
    d.append(el("summary", "ch-sec-title", name));
    return d;
  };
  const select = hub.picker;
  let project = "", agent = "", selected = "", filter = "", limit = 30, listTop = 0, turn = 0;
  const filters = [["", "All"], ["miss", names.miss], ["rated", "Rated tasks"], ["failed", "Failed acceptance"], ["corrections", "Corrections"], ["takeover", names.takeover], ...["pending","confirmed","excluded","unknown"].map(v => [v,names[v]])];
  const endpoint = "context/experience";
  hub.flagRequest = (payload) => api(endpoint + "/flag", payload);
  hub.registerLeave(() => { selected = ""; turn = 0; });
  hub.renderers.review = async (body, acts, opts) => {
    if (opts.reviewTask) { selected = opts.reviewTask.id; turn = opts.reviewTask.turn; }
    agent = hub.agent || "";
    const load = () => hub.loadActive();
    const open = (id, event) => {
      if (!selected) listTop = hub.page.scrollTop;
      selected = id;
      turn = 0;
      hub.loadActive({ restoreTop: scrollOnPurpose(event) ? (id ? 0 : listTop) : null });
    };
    const query = new URLSearchParams({ project, agent, days: hub.days, filter: selected ? "" : filter });
    const [data, detail] = await Promise.all([api(endpoint + "?" + query), selected && api(endpoint + "?taskID=" + encodeURIComponent(selected)).catch((e) => ({ error: e.message }))]);
    if (opts.stale()) return;
    const write = async (action, input) => {
      try {
        await api(endpoint + "/" + action, input);
        if (!opts.stale()) await load();
      } catch (e) { if (!opts.stale()) { statusErr(e); await load(); } }
    };
    const mutate = (text, action, input, cls) => {
      const b = button(text, () => hub.busy(b, () => write(action, input)), cls);
      b.disabled = data.readOnly;
      return b;
    };
    const tasks = data.tasks || [], sources = data.sources || [];
    const sourceTitle = new Map(sources.map(s => [s.ref, s.title || s.ref]));
    const pickFilter = (v) => { filter = v; limit = 30; load(); };
    const restore = () => {
      if (opts.restoreTop != null) requestAnimationFrame(() => {
        if (opts.stale()) return;
        hub.page.scrollTop = opts.restoreTop;
        arrived(hub.page);
      });
    };
    const tools = el("div", "ch-controls");
    for (const [key, name] of [["analysis", t("Window and tool analysis")], ["tune", t("Hub Tune")], ["clean", t("Clean")]]) {
      tools.append(button(name, () => hub.setTab(key)));
    }
    acts.replaceChildren(tools);
    body.replaceChildren();
    if (selected) {
      body.append(button("← " + t("Hub Review"), e => open("", e), "ch-back-task"));
      if (detail.error) { body.append(note(detail.error)); return; }
      drawDetail(body, detail, tasks, { opts, open, mutate, write, readOnly: data.readOnly, sourceTitle, projects: data.projects });
      restore();
      return;
    }
    const head = el("div", "ch-controls");
    const projects = [["", t("All projects")], ...data.projects.map(p => [p.dir, p.dir])];
    if (project && !projects.some(([dir]) => dir === project)) projects.push([project, project]);
    head.append(select(t("Project"), projects, project, (v) => {
      project = v;
      hub.projectSpace = data.projects.find(p => p.dir === v)?.space || "all";
      hub.agent = "";
      load();
    }));
    const agents = [...new Set([...sources.map(s => s.ref.split(":")[0]), ...tasks.map(r => r.task.agent), agent])].filter(Boolean);
    head.append(select(t("Harness"), [["", t("All harnesses")], ...agents.map(a => [a,a])], agent, (v) => { hub.agent = v; load(); }));
    head.append(segs([1,7,30].map(d => [d, d === 1 ? t("24 hours") : t(d + " days")]), hub.days, (v) => {
      hub.rememberDays(v);
      load();
    }));
    head.append(mutate(t("Review now"), "run", { project }, "pri"));
    body.append(head);
    const c = data.counts, panel = el("section", "ch-card ch-review-summary");
    const headline = el("div", "ch-sec-head");
    const byState = (key, name, value, cls) => {
      const b = button(name + " · " + value, () => pickFilter(filter === key ? "" : key), cls);
      b.setAttribute("aria-pressed", String(filter === key));
      return b;
    };
    headline.append(title(t("Suspected performance drop")), byState("pending", t("Needs review"), c.states.pending || 0, "ch-filter"));
    const grid = el("div", "ch-kpis");
    for (const [key, name, value] of [["miss", t("Missed expectations / reviewed"), `${c.miss} / ${c.total}`], ["rated", t("Rated tasks"), c.rated], ["failed", t("Failed acceptance"), c.failed], ["unknown", label("unknown"), c.states.unknown || 0]]) {
      const cell = byState(key, name, value, "ch-kpi");
      cell.replaceChildren(el("span", "ch-kpi-l", name), el("strong", "ch-kpi-v", String(value)));
      grid.append(cell);
    }
    const outcomes = el("div", "ch-controls");
    for (const state of ["confirmed", "excluded"]) outcomes.append(byState(state, label(state), c.states[state] || 0));
    outcomes.append(byState("corrections", t("Corrections"), c.corrections || 0), byState("takeover", label("takeover"), c.takeovers || 0));
    panel.append(headline, grid, outcomes, note(t("Each task counts once. Only your feedback counts as a miss. A failed check may overlap. These figures alone cannot identify a model regression.")));
    body.append(panel);
    const run = data.runs?.[0];
    const pending = sources.filter(s => !s.done && !s.active).length;
    const plan = fold(`${t("Review plan")} · ${data.plan ? t("On") : t("Off")} · ${t("Sessions in progress")} ${sources.filter(s => s.active).length} · ${t("Not reviewed")} ${pending}`);
    if (!tasks.length || run?.failed || data.flags) plan.open = true;
    plan.append(note(t("Local only. Every 15 minutes while running, check the latest 400 sessions. Process up to 12 idle sources, 500 parts each. Sessions active in the last 30 minutes wait. A summary is saved every 7 days. Filters above only affect the report. Choose a project to scope the run.")));
    if (data.plan) plan.append(note(data.planProject || t("All projects")));
    plan.append(mutate(data.plan ? t("Pause review plan") : t("Enable for this scope"), "plan", { enabled: !data.plan, project: data.plan ? data.planProject : project }));
    for (const r of data.runs || []) {
      plan.append(note(`${when(r.at)} · ${r.automatic ? t("Automatic") : t("Manual")} · ${t("Processed")} ${r.processed} · ${t("Ready to resume")} ${r.pending} · ${t("Skipped")} ${r.skipped} · ${t("Failed")} ${r.failed}`));
      for (const [ref, reason] of Object.entries(r.errors || {})) plan.append(note(ref + " · " + reason), mutate(t("Retry"), "run", { project, ref }));
    }
    const choices = sources.filter(s => !s.active);
    if (choices.length) {
      let ref = choices[0].ref;
      const picker = select(t("Sessions"), choices.map(s => [s.ref, `${s.ref.split(":")[0]} · ${s.title || s.ref}`]), ref, (v) => { ref = v; });
      const single = button(t("Review this session"), () => hub.busy(single, () => write("run", { project, ref })));
      single.disabled = data.readOnly;
      plan.append(picker, single);
    }
    if (data.flags) plan.append(note(t("Requests waiting to be linked") + " · " + data.flags));
    for (const s of data.reports || []) plan.append(note(`${when(s.at)} · ${t("Weekly snapshot")} ${s.counts.miss} / ${s.counts.total} · ${t("Revised since")} ${s.changed}`));
    body.append(plan);
    const rows = el("section", "ch-sec"), bar = el("div", "ch-sec-head");
    bar.append(title(t("Reviewed tasks")), select(t("Judgment"), filters.map(([id,name]) => [id,t(name)]), filter, pickFilter));
    rows.append(bar);
    const visible = tasks;
    if (!visible.length) rows.append(el("div", "ch-empty", t("No tasks here yet. Review idle sessions or change the filters.")));
    for (const row of visible.slice(0,limit)) {
      const task = row.task, item = el("div", "ch-row ch-card");
      const left = el("div", "ch-row-l");
      left.append(button(sourceTitle.get(row.ref) || row.ref, e => open(task.taskID, e), "ch-task-link"), note([task.agent, task.model, label(task.kind), when(task.endedAt), `${row.turns} ${t("turns")}`, row.corrections ? `${t("Corrections")} ${row.corrections}` : "", row.pendingRequests ? `${t("Requests waiting to be linked")} ${row.pendingRequests}` : "", label(row.outcome)].filter(Boolean).join(" · ")));
      item.append(left, hub.tag(label(row.current.state), row.current.state === "pending" ? "warn" : row.current.state === "confirmed" ? "bad" : ""));
      rows.append(item);
    }
    if (visible.length > limit) rows.append(button(t("Show more"), () => { limit += 30; load(); }));
    if (data.matches > tasks.length) rows.append(note(t("Showing the latest 200 tasks.")));
    const changes = el("section", "ch-sec");
    body.append(changes, rows);
    await hub.renderChangeSummary(changes, { project, agent }, { ...opts, openTask: (task, event) => open(task.taskID, event) });
    restore();
  };

  function drawDetail(body, data, tasks, { opts, open, mutate, write, readOnly, sourceTitle, projects }) {
    const { task, current, fields, change, trial } = data;
    turn = Math.min(turn, task.goals.length - 1);
    const id = task.taskID, base = { taskID: id, revision: task.revision };
    const box = el("section", "ch-card ch-review-summary");
    box.append(title(sourceTitle.get(task.goals[0].ref) || task.goals[0].ref), note([change.project, change.agent, change.model, when(change.endedAt), id].filter(Boolean).join(" · ")));
    const row = el("div", "ch-controls");
    row.append(hub.tag(label(current.state), "accent"), note(t("Current standard") + " · " + current.standard));
    box.append(row);
    for (const [field,name,values] of [["experience",t("My experience"),["miss","met","changed"]], ["acceptance",t("Acceptance check"),["passed","failed"]], ["outcome",t("Outcome"),["recovered","takeover","abandoned"]], ["kind",t("Task type"),["debug","change","review","writing","other"]]]) {
      const group = el("div", "ch-controls");
      group.append(el("span", "ch-note", name));
      const active = field === "kind" ? task.kind : fields[field];
      for (const value of values) {
        const b = mutate(label(value), "edit", { ...base, field, value }, active === value ? "pri" : "");
        b.setAttribute("aria-pressed", String(active === value));
        group.append(b);
      }
      if (active && field !== "kind") group.append(mutate(t("Remove rating"), "edit", { ...base, field, value: "" }));
      box.append(group);
    }
    body.append(box);
    const proof = el("section", "ch-sec");
    proof.append(title(t("Goal and delivery history")));
    for (const [i,g] of task.goals.entries()) {
      const cut = g.ref.indexOf(":"), agent = g.ref.slice(0,cut), session = g.ref.slice(cut+1);
      const panel = fold([`#${i+1}`, agent, g.model, label(g.signal), g.correction && t("Marked correction")].filter(Boolean).join(" · "));
      const evidence = el("div", "ch-evidence");
      const actions = el("div", "ch-controls");
      const returnTask = { id, turn: i };
      actions.append(button(t("Window diagnostics"), () => hub.setTab("window", { agent, session, returnTask })));
      if (!featuresOff.has("sessions")) actions.append(button(t("Open in Sessions"), (e) => magpie.call("sessions", "reveal", { id: session, agent }, e)));
      if (i || g.correction) actions.append(mutate(g.correction ? t("Unmark correction") : t("Mark as correction"), "edit", { ...base, field: g.correction ? "uncorrect" : "correction", value: String(i) }));
      if (i) actions.append(mutate(t("Split from here"), "edit", { ...base, field: "split", value: String(i) }));
      panel.append(evidence, actions);
      panel.ontoggle = async () => {
        if (!panel.open || opts.stale()) return;
        turn = i;
        if (evidence.childElementCount) return;
        evidence.append(note(t("Reading…")));
        try {
          const src = await api(`${endpoint}?taskID=${id}&turn=${i}`);
          if (opts.stale()) return;
          evidence.replaceChildren(note(t("Task request")), el("div", "", src.ask), note(t("Delivery")), el("div", "", src.reply || label("unknown")));
          const project = projects.find(p => p.dir === task.project);
          if (project && !readOnly) actions.append(button(t("Save as memory…"), () => hub.setTab("memory", {
            returnTask, draft: { space: project.space, ask: src.ask, evidence: { taskID: id, sessionKey: src.key, messageId: String(g.ask.index) } },
          })));
        } catch (e) { evidence.replaceChildren(note(e.message)); }
      };
      proof.append(panel);
      if (i === turn) panel.open = true;
    }
    const requestRow = (req, pending) => {
      const row = el("div", "ch-controls");
      row.append(button(t("Window diagnostics") + " · #" + req.id, () => hub.setTab("window", { requestID: req.id, time: req.time, returnTask: { id, turn } })));
      if (!readOnly) {
        const update = (name, field) => mutate(t(name), "edit", { ...base, field, value: req.id });
        if (pending) row.append(update("Link to this task", "request"), update("Remove flag", "dismissRequest"));
        else row.append(update("Unlink request", "unlinkRequest"));
      }
      proof.append(row);
    };
    for (const req of task.requests || []) requestRow(req, false);
    if (data.pendingRequests?.length) {
      proof.append(title(t("Requests waiting to be linked")));
      for (const req of data.pendingRequests) requestRow(req, true);
    }
    const others = tasks.filter(r => task.project && r.task.project === task.project && r.task.taskID !== id);
    if (others.length && !readOnly) {
      const picker = select(t("Continuation"), others.map(r => [r.task.taskID,sourceTitle.get(r.ref) || r.ref]), others[0].task.taskID, () => {});
      proof.append(picker, button(t("Merge continuation"), () => write("edit", { ...base, field: "merge", value: picker.value, otherRevision: others.find(r => r.task.taskID === picker.value).revision })));
    }
    body.append(proof);
    const learn = fold(t("Review standard and trial") + " · " + current.standard);
    learn.append(note(t("Only changes reminders for this project, task type, harness and model. Earlier rated tasks suggest a change. More recent independent examples test it. Your ratings are kept.")));
    if (trial.cue) learn.append(title((trial.enable ? t("Add reminder") : t("Retire reminder")) + " · " + label(trial.cue)));
    const score = (s) => `${t("False alarms")} ${s.falseAlarms} · ${t("Missed")} ${s.missed} · ${t("Reminders")} ${s.alerts}`;
    learn.append(note(`${t("Training")} ${trial.train?.length || 0} · ${t("Holdout")} ${trial.test?.length || 0}`), note(`${trial.previous.version} · ${score(trial.before)}`));
    if (trial.cue) learn.append(note(`${trial.proposed.version} · ${score(trial.after)}`));
    if (trial.eligible) learn.append(mutate(t("Use proposed standard"), "standard", { taskID: id, version: trial.proposed.version }, "pri"));
    else learn.append(note(t("No validated improvement yet. Keep observing.")));
    if (trial.canRevert) learn.append(mutate(t("Restore previous standard"), "standard", { taskID: id, version: current.standard, rollback: true }));
    for (const c of trial.test || []) learn.append(button(`${c.taskID.slice(0,8)} · ${label(c.label)} · ${Number(c.previous)} → ${Number(c.proposed)}`, event => open(c.taskID, event)));
    for (const j of task.judgments || []) learn.append(note(`${when(j.at)} · ${j.standard} · ${label(j.state)}`));
    body.append(learn);
    const changes = el("section", "ch-sec");
    body.append(changes);
    hub.renderChanges(changes, change, { ...opts, samples: data.samples || [], sourceTitle });
  }
})();
