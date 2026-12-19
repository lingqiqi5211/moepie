// Behavior changes linked to review tasks. All targets and saved diffs are
// resolved by the local API before a user can confirm a write.
(() => {
  const hub = window.ContextHub;
  const renderOwners = new WeakMap();
  const button = (label, action) => hub.btn(t(label), "", action);
  const time = (seconds) => seconds ? new Date(seconds * 1000).toLocaleString() : "–";

  function field(form, label, node) {
    const wrap = el("label", "ch-change-field");
    wrap.append(el("span", "", label), node);
    form.append(wrap);
    return node;
  }

  function input(form, label, options = {}) {
    const node = el("input", "");
    Object.assign(node, { type: "text", ...options });
    return field(form, label, node);
  }

  function area(form, label, maxLength) {
    const node = el("textarea", "");
    Object.assign(node, { required: true, rows: 2, maxLength });
    return field(form, label, node);
  }

  function select(form, label, choices) {
    return field(form, label, hub.picker(label, choices, choices[0][0], () => form.dispatchEvent(new Event("change"))));
  }

  function details(label) {
    const node = el("details", "ch-change-details");
    node.append(el("summary", "", t(label)));
    return node;
  }

  function status(change) {
    const labels = {
      preview: "Awaiting confirmation",
      applying: "Application interrupted",
      applied: "Applied",
      undoing: "Undo interrupted",
      undone: "Undone",
      manual_pending: "Manual action pending",
      pending: "Pending verification",
      incomparable: "Samples cannot be compared",
      improved: "Improvement observed",
      unchanged: "No difference observed",
      regressed: "Regression observed",
    };
    return labels[change] ? t(labels[change]) : change || "–";
  }

  function showPeriod(box, p, title) {
    const line = el("div", "ch-change-metrics");
    line.append(el("strong", "", title), el("span", "", `${time(p.start)} → ${time(p.end)}`),
      el("span", "", `${t("Tasks")} ${p.tasks}`),
      el("span", "", `${t("Corrections / tasks reporting a count")} ${p.corrections}/${p.tasksWithCorrections}`),
      el("span", "", `${t("Completed / known outcomes")} ${p.completed}/${p.tasksWithOutcome}`));
    box.append(line);
  }

  function showVerification(box, entry) {
    const v = entry.verification;
    const review = details("Verification samples");
    review.append(el("p", "", t("Comparison requires at least two tracked tasks per period from the same project, task type, harness and model, with evidence of the skill version used. Changes in these outcomes show an association.")));
    showPeriod(review, v.before, t("Before"));
    showPeriod(review, v.after, t("After"));
    review.append(el("p", "", `${t("Different scope or runtime")} ${v.different} · ${t("Unverified")} ${v.unverified}`));
    if (entry.samples?.length) {
      const samples = el("ul", "ch-change-samples");
      for (const sample of entry.samples) {
        const item = el("li", "", `${sample.taskID} · ${sample.agent || "–"} · ${sample.model || "–"} · ${sample.kind || "–"}`);
        item.append(el("div", "", `${sample.project || "–"} · ${time(sample.startedAt)} → ${time(sample.endedAt)}`),
          el("div", "", `${t("Skill version")} ${sample.skillVersion || t("Unknown")}`),
          el("div", "", `${t("Corrections")} ${sample.corrections ?? "–"} · ${t("Completed")} ${sample.completed == null ? "–" : sample.completed ? t("Yes") : t("No")}`),
          el("div", "", sample.evidenceRef));
        samples.append(item);
      }
      review.append(samples);
    }
    box.append(review);
  }

  function localTime(seconds) {
    if (!seconds) return "";
    const date = new Date(seconds * 1000);
    return new Date(date.getTime() - date.getTimezoneOffset() * 60000).toISOString().slice(0, 19);
  }

  function showSampleForm(box, entry, mutate, opts) {
    const section = details("Add or update a sample");
    const form = el("form", "ch-change-form");
    const byID = new Map(opts.samples.map(s => [s.taskID, s]));
    // Reopening a saved observation must retain the version and metrics the
    // user confirmed. A new suggestion has no inferred version or outcome.
    for (const sample of entry.samples || []) byID.set(sample.taskID, sample);
    if (byID.size) {
      const choices = [["", t("Enter manually")]];
      for (const s of byID.values()) {
        const name = opts.sourceTitle.get(s.evidenceRef) || s.evidenceRef;
        choices.push([s.taskID, `${time(s.endedAt)} · ${name} · ${s.taskID.slice(0, 8)}`]);
      }
      section.append(hub.picker(t("Fill from reviewed task"), choices, "", id => {
        const sample = byID.get(id) || {};
        taskID.value = id;
        for (const [key, control] of Object.entries({ project, agent, model, kind })) control.value = sample[key] || task[key] || "";
        startedAt.value = localTime(sample.startedAt);
        endedAt.value = localTime(sample.endedAt);
        skillVersion.value = sample.skillVersion || "";
        corrections.value = sample.corrections ?? "";
        evidenceRef.value = sample.evidenceRef || "";
        outcome = setOutcome(sample.completed);
      }));
      section.append(el("p", "ch-note", t("Check the times and outcome. Enter a skill digest only if you know which version actually ran.")));
    }
    const task = entry.task;
    const taskID = input(form, t("Sample task ID"), { required: true, maxLength: 256 });
    const project = input(form, t("Project root"), { value: task.project, maxLength: 4096 });
    const agent = input(form, t("Harness"), { value: task.agent, maxLength: 256 });
    const model = input(form, t("Model"), { value: task.model, maxLength: 256 });
    const kind = input(form, t("Task type"), { value: task.kind, maxLength: 256 });
    const startedAt = input(form, t("Started (local time)"), { type: "datetime-local", required: true, step: 1 });
    const endedAt = input(form, t("Ended (local time)"), { type: "datetime-local", required: true, step: 1 });
    const skillVersion = input(form, t("Skill SHA-256 observed in this task (optional)"), { maxLength: 64, pattern: "[a-fA-F0-9]{64}" });
    const corrections = input(form, t("Corrections (optional)"), { type: "number", min: 0, max: 10000, step: 1 });
    const outcomeField = el("div", "");
    form.append(outcomeField);
    function setOutcome(completed) {
      outcomeField.replaceChildren();
      const label = t("Task completed");
      const choices = [["", t("Unknown")], ["yes", t("Yes")], ["no", t("No")]];
      return field(outcomeField, label, hub.picker(label, choices, completed == null ? "" : completed ? "yes" : "no"));
    }
    let outcome = setOutcome();
    const evidenceRef = area(form, t("Evidence reference"), 2000);
    const submit = button("Save sample");
    submit.type = "submit";
    form.append(submit);
    form.onsubmit = (event) => {
      event.preventDefault();
      return mutate(submit, "sample", { id: entry.id, sample: {
        taskID: taskID.value, project: project.value, agent: agent.value, model: model.value, kind: kind.value,
        startedAt: Math.floor(new Date(startedAt.value).getTime() / 1000),
        endedAt: Math.floor(new Date(endedAt.value).getTime() / 1000),
        skillVersion: skillVersion.value, evidenceRef: evidenceRef.value,
        corrections: corrections.value === "" ? undefined : Number(corrections.value),
        completed: outcome.value === "" ? undefined : outcome.value === "yes",
      }});
    };
    section.append(form);
    box.append(section);
  }

  function showRecord(entry, readOnly, mutate, opts) {
    const box = el("article", "ch-change-card");
    const head = el("div", "ch-change-heading");
    head.append(el("strong", "", entry.skill || t("Manual change")), hub.tag(status(entry.status)));
    if (entry.status === "applied" || entry.status === "undone") head.append(hub.tag(status(entry.verification.status)));
    box.append(head, el("div", "ch-change-evidence", `${t("Evidence")} · ${entry.evidence}`));
    if (entry.mode === "manual") {
      box.append(el("p", "ch-change-evidence", entry.advice));
      return box;
    }
    box.append(el("div", "ch-change-path", entry.target), el("p", "", t("This project’s skill file serves compatible harnesses that read the displayed directory. Actual loading or use needs task evidence.")));
    const diff = el("pre", "ch-change-diff");
    diff.append(el("span", "ch-change-remove", `− ${entry.before}`), el("span", "ch-change-add", `+ ${entry.after}`));
    box.append(diff);
    const versions = details("Target versions");
    versions.append(el("div", "", `${t("Before")} ${entry.beforeVersion}`), el("div", "", `${t("After")} ${entry.afterVersion}`));
    box.append(versions);
    if (entry.fileState === "drifted" || entry.fileState === "unknown") {
      box.append(el("p", "ch-change-evidence", entry.fileState === "drifted" ? t("The file differs from the recorded version. Make a new preview from the current file before editing.") : t("The current file could not be checked.")));
    } else if (entry.status === "applied" || entry.status === "undone") {
      box.append(el("p", "", `${t("File version checked")} · ${time(entry.undoneAt || entry.appliedAt)}`));
    }
    const canWrite = !readOnly && entry.fileState === "current";
    if (canWrite && (entry.status === "preview" || entry.status === "applying")) {
      const apply = button(entry.status === "applying" ? "Resume application" : "Confirm and apply",
        () => mutate(apply, "apply", { id: entry.id }));
      box.append(apply);
    }
    if (canWrite && (entry.status === "applied" || entry.status === "undoing")) {
      const undo = button(entry.status === "undoing" ? "Resume undo" : "Undo change",
        () => mutate(undo, "undo", { id: entry.id }));
      box.append(undo);
    }
    if (entry.status === "applied" || entry.status === "undone") {
      showVerification(box, entry);
      if (!readOnly) showSampleForm(box, entry, mutate, opts);
    }
    return box;
  }

  function showProposal(box, task, mutate) {
    const section = details("Propose a change");
    const form = el("form", "ch-change-form");
    const choices = [["manual", t("Manual action")]];
    if (task.project && task.agent && task.endedAt) choices.unshift(["skill", t("Project skill step")]);
    const mode = select(form, t("Change type"), choices);
    const autoFields = el("div", "ch-change-form");
    const skill = input(autoFields, t("Project-owned skill folder name"), { required: true, maxLength: 64 });
    const before = input(autoFields, t("Current step (copy the complete line)"), { required: true, maxLength: 4096 });
    const after = input(autoFields, t("Replacement step"), { required: true, maxLength: 4096 });
    form.append(autoFields);
    const advice = area(form, t("Manual action and target"), 2000);
    const evidence = area(form, t("Review evidence or reference"), 2000);
    const submit = button("Preview change");
    submit.type = "submit";
    form.append(submit);
    function syncMode() {
      const manual = mode.value === "manual";
      autoFields.hidden = manual;
      for (const node of [skill, before, after]) node.disabled = manual;
      advice.parentElement.hidden = !manual;
      advice.disabled = !manual;
      submit.textContent = manual ? t("Save manual action") : t("Preview change");
    }
    form.onchange = syncMode;
    syncMode();
    form.onsubmit = (event) => {
      event.preventDefault();
      const extra = mode.value === "manual" ? { advice: advice.value } : { skill: skill.value, before: before.value, after: after.value };
      return mutate(submit, "preview", { task, mode: mode.value, evidence: evidence.value, ...extra });
    };
    section.append(form);
    box.append(section);
  }

  function owned(container, opts) {
    const key = {};
    renderOwners.set(container, key);
    return () => opts.stale?.() || renderOwners.get(container) !== key;
  }

  function changeQuery(filter, limit) {
    const q = new URLSearchParams({ limit });
    for (const [key, value] of Object.entries(filter)) if (value) q.set(key, value);
    return "context/changes?" + q;
  }

  hub.renderChanges = async (container, task, opts = {}) => {
    const stale = owned(container, opts);
    const body = el("section", "ch-changes");
    const statusLine = el("div", "ch-change-notice");
    statusLine.setAttribute("role", "status");
    const content = el("div", "ch-change-list");
    body.append(el("h3", "", t("Behavior changes")), statusLine, content);
    container.replaceChildren(body);
    const query = changeQuery({ taskID: task.taskID, project: task.project, agent: task.agent }, 100);
    let busy = false;
    async function refresh() {
      const result = await api(query);
      if (stale()) return;
      content.replaceChildren();
      if (!result.changes.length) content.append(el("div", "ch-empty", t("No changes recorded for this task.")));
      for (const entry of result.changes) content.append(showRecord(entry, result.readOnly, mutate, opts));
      if (result.readOnly) content.append(el("p", "", t("Open the desktop application to make changes.")));
      else showProposal(content, task, mutate);
    }
    async function mutate(trigger, action, payload) {
      if (stale() || busy) return;
      busy = true;
      trigger.disabled = true;
      statusLine.textContent = "";
      try {
        const entry = await api("context/changes/" + action, payload);
        if (stale()) return;
        await refresh();
        if (!stale()) opts.onChange?.(entry);
      } catch (err) {
        if (!stale()) statusLine.textContent = err.message || String(err);
      } finally {
        busy = false;
        trigger.disabled = false;
      }
    }
    statusLine.textContent = t("Loading…");
    try {
      await refresh();
      if (!stale()) statusLine.textContent = "";
    } catch (err) {
      if (!stale()) statusLine.textContent = err.message || String(err);
    }
  };

  hub.renderChangeSummary = async (container, { project, agent } = {}, opts = {}) => {
    const stale = owned(container, opts);
    const body = el("section", "ch-changes");
    body.append(el("h3", "", t("Recent changes and verification")));
    const info = el("div", "ch-change-list", t("Loading…"));
    body.append(info);
    container.replaceChildren(body);
    try {
      const { changes } = await api(changeQuery({ project, agent }, 20));
      if (stale()) return;
      info.replaceChildren();
      if (!changes.length) info.append(el("div", "ch-empty", t("No changes in this scope.")));
      for (const change of changes) {
        const row = el("div", "ch-change-summary-row");
        const label = change.skill || change.advice;
        const title = opts.openTask ? hub.btn(label, "", e => opts.openTask(change.task, e)) : el("strong", "", label);
        row.append(title, hub.tag(status(change.status)));
        if (change.status === "applied" || change.status === "undone") row.append(hub.tag(status(change.verification.status)));
        row.append(el("span", "ch-change-path", change.task.project || change.task.taskID));
        info.append(row);
      }
    } catch (err) {
      if (!stale()) info.textContent = err.message || String(err);
    }
  };
})();
