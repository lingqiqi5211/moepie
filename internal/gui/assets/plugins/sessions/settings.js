// The sessions plugin's part of Settings: General's Session terminal and
// Privacy's Agents' session history. Run after app.js, whose helpers it
// shares (el, segs, svg, api, writingPrefs, savePrefs, openProtoMenu,
// status), and before start.js draws Settings; drawn whether the plugin is
// on or off.

function renderSessionTerminal(s, keep) {
  const row = $("#sessionTerminalRow");
  row.hidden = !document.body.classList.contains("mac");
  if (row.hidden) return;
  const select = $("#sessionTerminalSelect");
  const apps = [...(s.terminalApps || [])];
  if (!apps.some((app) => app.id === "com.apple.Terminal")) apps.unshift({ id: "com.apple.Terminal", name: "Terminal" });
  const chosen = s.sessionTerminal || "system";
  // a default that is not a terminal opens Terminal, as the server does
  const defaultApp = apps.find((app) => app.id === s.terminalDefault) || apps.find((app) => app.id === "com.apple.Terminal");
  const options = [{ id: "system", name: t("System default ({name})", { name: defaultApp.name }) }];
  for (const app of apps) {
    if (app.id === defaultApp.id && app.id !== chosen) continue;
    options.push({ id: app.id, name: app.id === defaultApp.id ? t("{name} (fixed)", { name: app.name }) : app.name });
  }
  if (!options.some((app) => app.id === chosen)) {
    options.push({ id: chosen, name: t("Unavailable app ({id})", { id: chosen }) });
  }
  // the app's own menu, not a native select
  select.dataset.value = chosen;
  select.replaceChildren(el("span", "", options.find((app) => app.id === chosen).name), svg(CHEV, 11, 1.6));
  select.onclick = (e) => {
    e.stopPropagation();
    if (select.classList.contains("open")) return closeProtoMenu();
    openProtoMenu(select, options.map((app) => ({ v: app.id, name: app.name, note: "", literalName: true })), chosen, (v) => {
      if (v === chosen) return;
      // drawn at once; the save draws it again with what was kept
      select.dataset.value = v;
      select.firstChild.textContent = options.find((app) => app.id === v).name;
      savePrefs({ ...keep, sessionTerminal: v === "system" ? "" : v });
    }, "Session terminal", "sess-menu");
  };
}

// renderSessionReads: which agents' own session history magpie reads
// (RustCats on X: a new install showed every agent's sessions before
// anyone agreed). The Sessions page asks once; here it changes later.
// "Agents found later" is whether an agent with no row of its own is
// read, and drawn from the settings at once; each agent found on this
// computer has a row of its own, read from /api/sessions/reads when the
// Privacy part is shown (loadSessionReads).
const EXTRA_DIR_AGENTS = [
  ["agy", "Antigravity CLI"],
  ["claude", "Claude Code"],
  ["codex", "Codex"],
];
let extraDirAgent = "agy";

let sessionReads = null; // /api/sessions/reads, as last read
let sessionReadsSeq = 0;
function renderSessionReads(s) {
  const box = $("#sessionReadsList");
  const r = sessionReads || { asked: !!s?.sessionReads?.asked, all: !!s?.sessionReads?.all, found: [], extraDirs: s?.sessionReads?.extraDirs || {}, autoDirs: {} };
  const save = (body) => {
    const n = ++sessionReadsSeq;
    writingPrefs(api("sessions/reads", body))
      .then((got) => { if (n === sessionReadsSeq) { sessionReads = got; renderSessionReads(prefs); } })
      .catch((e) => { status(t(e.message), "err"); renderSessionReads(prefs); });
  };
  const row = (name, sub, on, fn) => {
    const rw = el("div", "row pref");
    const who = el("div", "who");
    who.append(el("div", "name", name));
    if (sub) who.append(el("div", "sub", sub));
    const val = el("div", "val");
    val.append(segs([["off", t("Off")], ["on", t("On")]], on ? "on" : "off", (v) => {
      if ((v === "on") !== on) fn(v === "on");
    }));
    rw.append(who, val);
    return rw;
  };
  const rows = [row(t("Agents found later"), t("Read the session history of an agent with no row here, one installed later too. Off, magpie reads only the agents turned on below; what its gateway served is counted either way"),
    r.asked && r.all, (on) => {
      // the agents with a row keep what their rows show
      const agents = {};
      for (const a of r.found || []) agents[a.agent] = !!a.on;
      save(Object.keys(agents).length ? { all: on, agents } : { all: on });
    })];
  for (const a of r.found || []) {
    const auto = r.autoDirs?.[a.agent] || [];
    const sub = auto.length ? t("Auto-discovered {n} extra folders from running processes", { n: auto.length }) : "";
    const rw = row(a.name, sub, a.on, (on) => save({ agents: { [a.agent]: on } }));
    if (auto.length) rw.querySelector(".sub").title = auto.join("\n");
    rw.dataset.agent = a.agent;
    rows.push(rw);
  }
  const extraMap = r.extraDirs || {};
  const saveExtra = (aid, mutate, onFail) => {
    const cur = (sessionReads?.extraDirs || s?.sessionReads?.extraDirs || {})[aid] || [];
    const next = mutate(cur);
    if (!next) return;
    if (!sessionReads) sessionReads = { ...r, extraDirs: { ...extraMap } };
    sessionReads.extraDirs = { ...(sessionReads.extraDirs || {}), [aid]: next };
    if (!next.length) delete sessionReads.extraDirs[aid];
    const n = ++sessionReadsSeq;
    renderSessionReads(prefs);
    writingPrefs(api("sessions/reads", { extraDirs: { [aid]: next } }))
      .then((got) => { if (n === sessionReadsSeq) { sessionReads = got; renderSessionReads(prefs); } })
      .catch((e) => {
        status(t(e.message), "err");
        onFail?.();
        loadSessionReads();
      });
  };
  const extraRow = el("div", "row pref session-extra-dirs");
  const extraWho = el("div", "who");
  extraWho.append(
    el("div", "name", t("Extra session folders")),
    el("div", "sub", t("Additional folders or glob patterns to scan when another tool isolates an agent's sessions")),
  );
  const items = el("div", "sed-list");
  for (const [aid, alabel] of EXTRA_DIR_AGENTS) {
    for (const dir of extraMap[aid] || []) {
      const chip = el("div", "sed-item");
      const pathEl = el("code", "sed-path", dir);
      pathEl.title = dir;
      chip.append(el("span", "sed-agent", alabel), pathEl);
      const rm = el("button", "text sed-rm", "×");
      rm.type = "button";
      rm.title = t("Remove");
      rm.setAttribute("aria-label", t("Remove"));
      rm.onclick = () => saveExtra(aid, (cur) => cur.filter((x) => x !== dir));
      chip.append(rm);
      items.append(chip);
    }
  }
  if (items.childElementCount) extraWho.append(items);
  const addBar = el("div", "sed-add");
  const curLabel = () => (EXTRA_DIR_AGENTS.find(([id]) => id === extraDirAgent) || EXTRA_DIR_AGENTS[0])[1];
  const pick = el("button", "proto pick sed-pick");
  pick.type = "button";
  pick.append(el("span", "", curLabel()), svg(CHEV, 11, 1.6));
  pick.onclick = (e) => {
    e.stopPropagation();
    if (pick.classList.contains("open")) return closeProtoMenu();
    openProtoMenu(pick, EXTRA_DIR_AGENTS.map(([v, name]) => ({ v, name, note: "", literalName: true })), extraDirAgent, (v) => {
      extraDirAgent = v;
      pick.firstChild.textContent = curLabel();
    }, "Agent", "sess-menu");
  };
  const inp = el("input", "sed-input");
  inp.type = "text";
  inp.placeholder = t("Folder path or glob (e.g. ~/sessions/*)");
  inp.setAttribute("aria-label", t("Extra session folders"));
  const addBtn = el("button", "text sed-btn", t("Add"));
  addBtn.type = "button";
  const submit = () => {
    const v = inp.value.trim();
    if (!v) return;
    const aid = extraDirAgent;
    saveExtra(aid, (cur) => {
      if (cur.includes(v)) { inp.value = ""; return null; }
      inp.value = "";
      return [...cur, v];
    }, () => {
      const curInp = $("#sessionReadsList .sed-input");
      if (curInp && !curInp.value) curInp.value = v;
    });
  };
  addBtn.onclick = submit;
  inp.onkeydown = (e) => { if (e.key === "Enter") { e.preventDefault(); submit(); } };
  addBar.append(pick, inp, addBtn);
  extraWho.append(addBar);
  extraRow.append(extraWho);
  rows.push(extraRow);
  box.replaceChildren(...rows);
}
function loadSessionReads() {
  const n = ++sessionReadsSeq;
  api("sessions/reads").then((got) => {
    if (n !== sessionReadsSeq) return;
    sessionReads = got;
    renderSessionReads(prefs);
  }).catch(() => {}); // the row drawn from the settings stays
}
