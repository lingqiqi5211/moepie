// Run previews with the selected connection's real permissions. Never put
// issued tokens into application state, logs, URLs, or persistent storage.
(() => {
  const hub = window.ContextHub;

  const note = s => el("p", "ch-note", s);
  const check = (name, checked = false) => {
    const wrap = el("label", "ch-controls");
    const box = el("input", "ch-check");
    box.type = "checkbox";
    box.checked = checked;
    wrap.append(box, name);
    return { wrap, box };
  };
  const input = (name) => {
    const field = el("input", "ch-input");
    field.placeholder = name;
    field.setAttribute("aria-label", name);
    return field;
  };
  hub.registerLeave(() => hub.body?.querySelectorAll(".ch-secret").forEach(n => { n.value = ""; n.remove(); }));
  hub.projectPicker = (projects, value, update) => {
    return hub.picker(t("Registered project"), [["global", t("Global memory")], ...projects.map(p => [p.space, p.dir])], value, update);
  };
  hub.shareOption = () => check(t("Share this global entry with permitted connections"));
  hub.connections = (data, opts) => {
    const fold = el("details", "ch-card ch-review-fold");
    fold.append(el("summary", "ch-sec-title", `${t("Harness access")} · ${data.grants?.length || 0} · ${t("Corrections to review")} ${data.corrections?.length || 0}`));
    if (data.readOnly) {
      fold.append(note(t("Manage connections on the desktop.")));
      return fold;
    }
    const form = el("div", "ch-controls"), secret = el("div", "ch-sec"), results = el("div", "ch-sec");
    const harness = input("Harness");
    const project = hub.projectPicker(data.projects, "global", () => {});
    const includeGlobal = check(t("Include shared global entries"));
    const query = input(t("Preview query"));
    const params = () => ({ harness: harness.value.trim(), dir: data.projects.find(p => p.space === project.value)?.dir || "", includeGlobal: includeGlobal.box.checked });
    const button = (name, action, payload) => {
      const b = hub.btn(name, "", () => hub.busy(b, async () => {
        try {
          const item = payload();
          if (action === "admin" || action === "grant") {
            const message = action === "admin" ? t("This key can read and edit every memory. Keep it out of assistant environments.") : t("This replaces any previous key for this Harness and scope.");
            if (!await confirmAction(name, message, name) || opts.stale()) return;
          }
          const result = await api("memory/connections/" + action, item);
          if (opts.stale()) return;
          if (action === "preview") {
            results.replaceChildren(note(t("Preview only. Usage counts are unchanged.")));
            if (!result.hits?.length) results.append(note(t("No visible memories. Check the project and access grant.")));
            for (const {memory:m} of result.hits || []) results.append(el("strong", "ch-row-t", `${m.title} · v${m.version}`), note(m.body));
          } else if (result.token) {
            const field = input(result.grant.management ? "MOEPIE_MEMORY_ADMIN_TOKEN" : "MOEPIE_MEMORY_TOKEN");
            field.readOnly = true;
            field.classList.add("ch-secret");
            field.value = result.token;
            secret.replaceChildren(note(field.placeholder + " · " + t("Shown once. Set in the target environment.")), field, hub.btn(t("Close"), "", () => { field.value = ""; hub.loadActive(); }));
            field.focus(); field.select();
          } else hub.loadActive();
        } catch (err) { if (!opts.stale()) statusErr(err); }
      }));
      return b;
    };
    form.append(harness, project, includeGlobal.wrap, button(t("Issue key"), "grant", params), query, button(t("Preview retrieval"), "preview", () => ({ ...params(), text: query.value })));
    fold.append(note(t("Choose a Library project. Set MOEPIE_MEMORY_TOKEN in the assistant environment, then run moepie mem context --json. A preview uses existing grants.")), form, secret, results);
    for (const grant of data.grants || []) {
      const row = el("div", "ch-row"), left = el("div", "ch-row-l");
      const dir = data.projects.find(p => p.space === grant.projectSpace)?.dir;
      left.append(el("strong", "ch-row-t", [grant.harness, grant.management ? t("Management") : dir || grant.projectSpace, grant.includeGlobal && t("Shared global")].filter(Boolean).join(" · ")));
      const u = data.usage?.[grant.id] || {};
      if (!grant.management) left.append(note(`${t("Returned")} ${u.returned || 0} · ${t("Details")} ${u.details || 0} · ${t("Adopted")} ${u.adopted || 0} · ${t("Corrected")} ${u.corrected || 0}`));
      row.append(left, button(t("Revoke"), "revoke", () => ({id: grant.id})));
      fold.append(row);
    }
    for (const c of data.corrections || []) fold.append(note(`${c.harness} · ${c.memoryId} · v${c.version} · ${c.reason}`), button(t("Mark reviewed"), "resolve", () => ({id:c.id})));
    fold.append(button(t("Issue terminal management key"), "admin", () => ({})));
    return fold;
  };
  hub.revisionForm = (m, host, source) => {
    const box = el("div", "ch-sec");
    const title = input(t("Title")), reason = input(t("Reason for update"));
    title.value = m.title;
    const body = el("textarea", "ch-textarea");
    body.setAttribute("aria-label", t("Memory content in Markdown…"));
    body.value = m.body;
    if (source) box.append(note(source.ask));
    box.append(title, body, reason);
    const share = hub.shareOption();
    if (m.space === "global") { share.box.checked = !!m.shared; box.append(share.wrap); }
    const save = hub.btn(t("Save new version"), "pri", () => hub.busy(save, async () => {
      try {
        await api("memory/evolve", { oldId: m.id, note: reason.value, next: { title: title.value, body: body.value, expectedVersion: m.version, shared: share.box.checked, space: m.space, evidence: source?.evidence } });
        if (host.isConnected) hub.setTab("memory");
      } catch (e) { statusErr(e); }
    }));
    box.append(save, hub.btn(t("Cancel"), "", () => box.remove()));
    host.querySelector(".ch-revision")?.remove();
    box.classList.add("ch-revision");
    host.append(box);
    title.focus();
  };
})();
