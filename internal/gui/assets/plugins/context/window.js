"use strict";

// The Context tab owns its reads for one visit. Routing uses the same
// composition card independently for its selected request.
(() => {
  const hub = window.ContextHub;
  const RANGES = [["1", "Today"], ["7", "7 days"], ["30", "30 days"]];
  const SESSION_PAGE = 50;
  const POLL_MS = { history: 15000, live: 4000 };
  let visit;

  const sessionKey = (agent, key) => JSON.stringify([agent, key]);
  const requestID = (value) => Number.isSafeInteger(+value) && +value > 0 ? +value : 0;
  const read = (path, signal) => api(path, undefined, undefined, signal);
  const note = (text) => el("p", "usage-note", text);
  const button = (label, fn) => hub.btn(t(label), "", fn);

  function routeDay(id, time) {
    if (/^\d{4}-\d{2}-\d{2}/.test(time || "")) return time.slice(0, 10);
    // Gateway route IDs start at Unix milliseconds. Keep a valid day for
    // live queries and for older links or fixtures that use a short ID.
    const date = id >= 1e12 && id < 1e14 ? new Date(id) : new Date();
    const y = date.getFullYear();
    const m = String(date.getMonth() + 1).padStart(2, "0");
    const d = String(date.getDate()).padStart(2, "0");
    return `${y}-${m}-${d}`;
  }

  function liveSessions(routes, history, kit) {
    const byID = new Map(routes.map((r) => [r.id, r]));
    const known = new Map();
    for (const s of history?.sessions || []) for (const p of s.points) known.set(p.id, s);
    const explicit = new Map();
    for (const r of routes) {
      const s = known.get(r.id);
      if (!s || !r.conv) continue;
      const key = sessionKey(r.agent, r.conv);
      if (!explicit.has(key)) explicit.set(key, s);
      else if (explicit.get(key)?.key !== s.key) explicit.set(key, null);
    }
    const groups = new Map();
    for (const r of routes) {
      if (!r.prompt?.tokens || r.kind) continue;
      const s = known.get(r.id) || (!r.parentSession && !r.session && explicit.get(sessionKey(r.agent, r.conv)));
      const agent = s?.agent || r.agent || "scripts";
      const key = s?.key || r.parentSession || r.session || r.conv || `#${r.id}`;
      const id = sessionKey(agent, key);
      if (!groups.has(id)) groups.set(id, { agent, key, title: s?.title, points: [], peak: 0, window: 0, compacts: 0 });
      const session = groups.get(id);
      session.points.push({ id: r.id, time: r.time, tokens: r.prompt.tokens, window: r.prompt.window });
      session.peak = Math.max(session.peak, r.prompt.tokens);
      session.window = Math.max(session.window, r.prompt.window || 0);
    }
    for (const s of groups.values()) {
      s.points.sort((a, b) => a.time.localeCompare(b.time) || a.id - b.id);
      const last = s.points.at(-1);
      const route = byID.get(last.id);
      Object.assign(s, { latestId: last.id, last: last.time, model: route.model, requests: s.points.length });
      s.compacts = s.points.filter((p, i) => i && kit.compacted(s.points[i - 1].tokens, p.tokens)).length;
    }
    return [...groups.values()].sort((a, b) => b.last.localeCompare(a.last));
  }

  function mount(body, actions) {
    const kit = window.ContextWindow;
    const root = el("div", "ctx-pane ctx-window");
    const controls = el("div", "ctx-window-controls");
    const remark = el("div", "ctx-window-status");
    remark.setAttribute("role", "status");
    const list = el("div", "ctx-window-list");
    const detail = el("section", "ctx-window-detail");
    const stats = el("section", "ctx-window-stats");
    const replay = el("details", "ctx-window-replay");
    const replayTitle = el("summary", "");
    const replayBody = el("div", "ctx-window-replay-body");
    replay.append(replayTitle, replayBody);
    root.append(remark, list, detail, stats, replay);
    body.replaceChildren(root);
    if (actions) actions.replaceChildren(controls);
    else root.prepend(controls);

    let days = String(hub.days || 7);
    let auto = true;
    try { auto = localStorage.getItem("magpie.ctxWindowAuto") !== "0"; } catch {}
    if (!RANGES.some(([id]) => id === days)) days = "7";
    let source = "history", agent = hub.agent || "all", shown = SESSION_PAGE;
    let target = null, broadening = false, scrollOnPick = false;
    let history, live, liveRoutes = new Map(), historySignature, liveSignature;
    let load, routeLoad, tuneLoad, timer, disposed = false;
    let loadedRoute, failedRoute, tune, tuneError, pollingError;
    let listSignature, detailSignature, statsSignature, tuneSignature;
    let card;

    const stored = (key, value) => { try { localStorage.setItem(key, value); } catch {} };
    const rangeName = () => t(RANGES.find(([id]) => id === days)[1]);
    const available = () => source === "history" ? history?.sessions || [] : live || [];
    const fits = (s) => (!target?.session || s.key === target.session) && (!target?.agent || s.agent === target.agent);
    const findSession = () => {
      const rows = available();
      if (target?.requestID) {
        const exact = rows.find((s) => s.points.some((p) => p.id === target.requestID));
        if (exact) return exact;
      }
      if (target?.session) return rows.find(fits);
      return undefined;
    };
    const clearRequest = () => {
      routeLoad?.abort();
      routeLoad = null;
      loadedRoute = failedRoute = null;
    };
    const removeCard = () => {
      card?.ctxDispose();
      card = null;
    };

    function select(next, scroll = false) {
      clearRequest();
      target = next;
      if (scroll && target?.agent && target.agent !== agent) agent = target.agent;
      shown = SESSION_PAGE;
      scrollOnPick = scroll;
      draw();
    }

    function filter(which) {
      agent = which;
      hub.agent = which === "all" ? "" : which;
      if (which !== "all" && (findSession()?.agent || target?.agent) !== which) select(null);
      else { shown = SESSION_PAGE; draw(); }
    }

    function rememberDays(value) {
      days = value;
      hub.rememberDays(value);
    }

    function changeRange(value) {
      if (days === value) return;
      rememberDays(value);
      history = undefined;
      historySignature = undefined;
      tuneLoad?.abort();
      tuneLoad = tune = tuneError = null;
      load?.abort();
      load = null;
      drawControls();
      draw();
      refresh();
      if (replay.open) readReplay();
    }

    function changeSource(value) {
      if (source === value) return;
      source = value;
      load?.abort();
      load = null;
      select(null);
      drawControls();
      refresh();
      if (source === "history" && replay.open) readReplay();
    }

    function drawControls() {
      if (actions && controls.parentNode !== actions) actions.replaceChildren(controls);
      const sources = segs([["history", t("History")], ["live", t("Live")]], source, changeSource);
      sources.setAttribute("aria-label", t("Request source"));
      const range = segs(RANGES.map(([id, name]) => [id, t(name)]), days, changeRange);
      range.setAttribute("aria-label", t("Time range"));
      range.hidden = source !== "history";
      const refreshButton = button("Refresh", () => {
        if (failedRoute) { failedRoute = null; drawDetail(findSession()); }
        refresh();
        if (source === "history" && replay.open) readReplay(true);
      });
      const toggle = el("label", "ctx-window-auto");
      const check = el("input");
      check.type = "checkbox";
      check.checked = auto;
      check.onchange = () => {
        auto = check.checked;
        stored("magpie.ctxWindowAuto", auto ? "1" : "0");
        if (auto) refresh();
        else clearTimeout(timer);
      };
      toggle.append(check, t("Auto-refresh"));
      controls.replaceChildren(sources, range, toggle, refreshButton);
    }

    function drawList(rows, selected) {
      const agents = [...new Set([...(history?.agents || []).map((a) => a.agent), ...rows.map((s) => s.agent), ...(agent === "all" ? [] : [agent])])];
      const signature = JSON.stringify([document.documentElement.lang, source, !!history, !!live, agents.map(kit.agentLabel), rows, agent, shown, selected?.key, target?.requestID]);
      if (signature === listSignature) return;
      listSignature = signature;
      const focused = document.activeElement?.closest(".ctx-sess-row");
      const focusedKey = list.contains(focused) ? focused.dataset.session : null;
      const head = el("div", "row-head ctx-sess-head");
      head.append(el("span", "label", t("Sessions")), el("span", "grow"));
      if (agents.length) {
        head.append(hub.picker(t("Harness"), [["all", t("All")], ...agents.map(id => [id, kit.agentLabel(id)])], agent, filter));
      }
      list.replaceChildren(head);
      if (source === "history" ? !history : !live) return;
      const matching = rows.filter((s) => agent === "all" || s.agent === agent);
      if (!matching.length) {
        list.append(note(t(source === "history" ? "No sessions in this range" : "No recent gateway requests with context measurements")));
        return;
      }
      const page = matching.slice(0, shown);
      if (selected && matching.includes(selected) && !page.includes(selected)) page.push(selected);
      const group = el("div", "ctx-sess-list");
      for (const s of page) {
        const open = s === selected;
        const row = kit.sessionRow(s, open, open ? target?.requestID : undefined, () => {
          select(open ? null : { agent: s.agent, session: s.key }, !open);
        });
        const trigger = row.firstElementChild;
        trigger.dataset.session = sessionKey(s.agent, s.key);
        group.append(row);
      }
      list.append(group);
      if (focusedKey) [...group.querySelectorAll(".ctx-sess-row")].find((b) => b.dataset.session === focusedKey)?.focus({ preventScroll: true });
      if (matching.length > shown) list.append(button("Show more", () => { shown += SESSION_PAGE; drawList(rows, selected); }));
    }

    function drawStats() {
      const agents = source === "history" ? (history?.agents || []).filter((a) => agent === "all" || a.agent === agent) : [];
      const signature = JSON.stringify([document.documentElement.lang, agents, agents.map(a => kit.agentLabel(a.agent))]);
      if (signature === statsSignature) return;
      statsSignature = signature;
      stats.replaceChildren();
      if (!agents.length) return;
      const head = el("div", "row-head ctx-sess-head");
      head.append(el("span", "label", t("Through magpie")));
      const grid = el("div", "ctx-agents");
      for (const a of agents) grid.append(kit.agentCard(a, (id, time) => select({ agent: a.agent, requestID: id, time }, true)));
      stats.append(head, grid);
    }

    async function readRequest(id, time) {
      if (routeLoad || loadedRoute?.id === id || failedRoute?.id === id || !id) return;
      const pending = routeLoad = new AbortController();
      try {
        const route = await read(`gateway/route?id=${id}&day=${routeDay(id, time)}`, pending.signal);
        if (routeLoad !== pending) return;
        if (route?.id === id) loadedRoute = route;
        else failedRoute = { id, message: t("No context measurements were captured for this request.") };
      } catch (error) {
        if (routeLoad !== pending) return;
        failedRoute = { id, message: error.message };
      } finally {
        if (routeLoad === pending) {
          routeLoad = null;
          drawDetail(findSession());
        }
      }
    }

    function openPoint(s, pt) {
      if (!featuresOff.has("routing") && window.openRoute) {
        window.openRoute(pt.id, pt.time, { context: true }).catch(statusErr);
      } else select({ session: s.key, agent: s.agent, requestID: pt.id, time: pt.time });
    }

    function drawDetail(s) {
      const id = target?.requestID || s?.latestId;
      const points = s?.points || [];
      const point = points.find((p) => p.id === id);
      const route = (source === "live" && liveRoutes.get(id)) || (loadedRoute?.id === id ? loadedRoute : null);
      const summary = s?.latest && id === s.latestId ? { id, agent: s.agent, model: s.model, prompt: s.latest, done: true } : null;
      const request = route?.prompt ? route : summary;
      const failure = failedRoute?.id === id ? failedRoute : null;
      if (id && !route && !summary && (point || (history && !broadening) || source === "live")) readRequest(id, point?.time || target?.time);
      const signature = JSON.stringify([document.documentElement.lang, target, s?.key, id, points, route, request, failure, !!history, !!live, broadening, typeof hub.flagRequest]);
      if (signature === detailSignature) return;
      detailSignature = signature;
      const nav = el("div", "ctx-window-request");
      if (s || id) {
        const label = el("div", "ctx-window-request-pick", t("Request"));
        const options = points.map((p, i) => [String(p.id), t("Request {n}", { n: i + 1 }) + " · " + kit.agentLabel(s.agent) + " · #" + p.id]);
        if (id && !point) options.push([String(id), "#" + id]);
        if (options.length) {
          label.append(hub.picker(t("Request"), options, String(id), (value) => {
            select({ session: s?.key, agent: s?.agent, requestID: +value });
            detail.querySelector(".ch-picker")?.focus({ preventScroll: true });
          }));
          nav.append(label);
        }
        const session = s?.key || route?.parentSession || route?.session || target?.session;
        const who = s?.agent || route?.agent || target?.agent;
        if (session && who && !session.startsWith("#") && !featuresOff.has("sessions")) {
          const open = button("Open in Sessions");
          open.onclick = (e) => magpie.call("sessions", "reveal", { id: session, agent: who }, e);
          nav.append(open);
        }
        if (!web && id && session && !session.startsWith("#") && who && typeof hub.flagRequest === "function") {
          const flag = button("Flag for review", async () => {
            try {
              const saved = await hub.busy(flag, () => hub.flagRequest({ session, agent: who, requestID: id, day: routeDay(id, point?.time || route?.time || target?.time) }));
              if (saved !== false && flag.isConnected) { flag.textContent = t("Flagged for review"); flag.disabled = true; }
            } catch (error) { if (!disposed) statusErr(error); }
          });
          nav.append(flag);
        }
      }
      const content = [];
      if (nav.childElementCount) content.push(nav);
      if (!request) {
        if (route || failure) content.push(note(failure?.message || t("No context measurements were captured for this request.")));
        else if (id || target?.session) content.push(note((id && (broadening || !history || routeLoad)) ? t("Reading…") : t("No context measurements were captured for this session in this range.")));
      }
      if (request || point) {
        const p = request || { id, agent: s.agent, done: true, prompt: { tokens: point.tokens, window: point.window, parts: [] } };
        const cache = route?.prompt ? kit.cacheOf(route) : point && !point.cache_unknown && (point.cache || request?.prompt.counted) ? { read: point.cache || 0, total: point.tokens } : null;
        const opts = {
          cache, series: points, place: "window", pointOnly: !request,
          crumbs: [kit.agentLabel(s?.agent || p.agent), s && (s.title || s.key), "#" + id],
          onPoint: (pt) => openPoint(s, pt),
        };
        if (card) card.ctxUpdate(p, opts);
        else card = window.ctxCard(p, opts);
        content.push(card);
      } else removeCard();
      if (card && card.parentNode === detail && content.at(-1) === card) {
        while (detail.firstChild !== card) detail.firstChild.remove();
        card.before(...content.slice(0, -1));
      } else detail.replaceChildren(...content);
      if (scrollOnPick && (s || request || route || failure)) {
        scrollOnPick = false;
        // Keep the row under the pointer when the start of the card is already visible.
        const top = detail.getBoundingClientRect().top;
        if (top < 0 || top >= window.innerHeight) detail.scrollIntoView({ block: "start" });
      }
    }

    const replayActions = {
      busy: "",
      begin(key) {
        if (disposed || this.busy) return false;
        this.busy = key;
        drawReplay();
        return true;
      },
      async finish() {
        if (disposed) return;
        tuneLoad?.abort();
        tuneLoad = null;
        await readReplay(true);
        this.busy = "";
        if (!disposed) drawReplay();
      },
    };
    function drawReplay() {
      const signature = JSON.stringify([document.documentElement.lang, tune, tuneError, agent, days, replayActions.busy, tune?.agents?.map(a => kit.agentLabel(a.agent))]);
      if (signature === tuneSignature) return;
      tuneSignature = signature;
      replayBody.replaceChildren();
      if (tuneError) replayBody.append(note(tuneError), button("Retry", () => readReplay(true)));
      else if (!tune) replayBody.append(note(t("Working it out from your sessions…")));
      else {
        root.classList.toggle("tune-still", !!root.dataset.replayed);
        root.dataset.replayed = "1";
        kit.renderTune(replayBody, tune, agent, rangeName(), replayActions);
      }
    }

    async function readReplay(force = false) {
      if (disposed || tuneLoad || (tune && !force)) return;
      tuneError = null;
      drawReplay();
      const pending = tuneLoad = new AbortController();
      try {
        const data = await read("tune?days=" + days, pending.signal);
        if (tuneLoad === pending) tune = data;
      } catch (error) {
        if (tuneLoad === pending) tuneError = error.message;
      } finally {
        if (tuneLoad === pending) { tuneLoad = null; drawReplay(); }
      }
    }
    replay.ontoggle = () => { if (replay.open && source === "history") readReplay(); };

    function draw() {
      const ready = source === "history" ? !!history : !!live;
      remark.textContent = pollingError || (ready ? "" : t(source === "history" ? "Reading the routing history…" : "Reading…"));
      replay.hidden = source !== "history";
      replayTitle.textContent = t("Parameter replay");
      const selected = findSession();
      drawList(available(), selected);
      drawDetail(selected);
      drawStats();
      if (replay.open) drawReplay();
    }

    function schedule() {
      clearTimeout(timer);
      if (!disposed && auto && !document.hidden) timer = setTimeout(refresh, POLL_MS[source]);
    }

    async function refresh() {
      clearTimeout(timer);
      if (disposed || load || document.hidden) return;
      const pending = load = new AbortController();
      pollingError = null;
      try {
        if (source === "history") {
          const data = await read("context?days=" + days, pending.signal);
          if (load !== pending) return;
          const signature = JSON.stringify(data);
          if (signature !== historySignature) { history = data; historySignature = signature; }
          if (broadening && !findSession() && days !== "30") { changeRange("30"); return; }
          broadening = false;
        } else {
          const trace = await read("gateway/trace", pending.signal);
          if (load !== pending) return;
          const routes = (trace.routes || []).filter((r) => r.prompt);
          const signature = JSON.stringify(routes);
          if (signature !== liveSignature) {
            liveSignature = signature;
            liveRoutes = new Map(routes.map((r) => [r.id, r]));
            live = liveSessions(routes, history, kit);
          }
        }
      } catch (error) {
        if (load === pending) { pollingError = error.message; broadening = false; }
      } finally {
        if (load === pending) { load = null; draw(); schedule(); }
      }
    }

    function visibility() {
      if (document.hidden) clearTimeout(timer);
      else if (auto || (source === "history" ? !history : !live)) refresh();
    }
    document.addEventListener("visibilitychange", visibility);

    return {
      root,
      open(opts) {
        if (opts.session || opts.requestID) {
          source = "history";
          broadening = true;
          select({ session: opts.session || "", agent: opts.agent || "", requestID: requestID(opts.requestID), time: opts.time }, true);
        } else if (opts.agent) filter(opts.agent);
        if (!opts.quiet || controls.parentNode !== actions) drawControls();
        draw();
        if (opts.force && replay.open && source === "history") readReplay(true);
        if (opts.force || broadening || !history && source === "history" || !live && source === "live") return refresh();
      },
      leave() {
        disposed = true;
        clearTimeout(timer);
        document.removeEventListener("visibilitychange", visibility);
        load?.abort();
        tuneLoad?.abort();
        load = tuneLoad = null;
        clearRequest();
        removeCard();
        root.remove();
        controls.remove();
      },
    };
  }

  hub.renderers.window = (body, actions, opts = {}) => {
    if (!visit || visit.root.parentNode !== body) {
      visit?.leave();
      visit = mount(body, actions);
    }
    return visit.open(opts);
  };
  hub.registerLeave(() => { visit?.leave(); visit = null; });
})();
