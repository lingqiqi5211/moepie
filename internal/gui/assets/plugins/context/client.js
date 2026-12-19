// Secondary tools keep their owning page selected in the sidebar.
(() => {
  const TABS = [
    ["review", "Hub Review"],
    ["window", "Window diagnostics"],
    ["memory", "Memory library"],
  ];
  const parents = new Map([["review", "review"], ["window", "window"], ["memory", "memory"],
    ["analysis", "review"], ["tune", "review"], ["clean", "review"], ["organize", "memory"]]);

  const PART_COLORS = {
    system: "var(--c1)",
    tools: "var(--c6)",
    skills: "var(--c3)",
    memory: "var(--c2)",
    files: "var(--c4)",
    results: "var(--c5)",
    chat: "var(--c7)",
  };

  function fmtK(n) {
    n = Math.max(0, Math.round(n || 0));
    const trim = (x, d) => x.toFixed(d).replace(/\.0+$/, "");
    if (n >= 1e6) return trim(n / 1e6, n >= 1e7 ? 1 : 2) + "M";
    if (n >= 1e3) return trim(n / 1e3, n >= 1e5 ? 0 : 1) + "K";
    return String(n);
  }
  const fmtPct = (x) => Math.round((x || 0) * 100) + "%";

  function btn(label, cls, onClick) {
    const b = el("button", "ch-btn" + (cls ? " " + cls : ""), label);
    b.type = "button";
    if (onClick) b.onclick = onClick;
    return b;
  }

  function tag(label, tone) {
    return el("span", "ch-tag" + (tone ? " " + tone : ""), label);
  }

  const hub = window.ContextHub = {
    tab: "review",
    days: 7,
    agent: "",
    rememberDays(value) {
      hub.days = Number(value);
      try {
        localStorage.setItem("magpie.contextHubDays", String(value));
        localStorage.setItem("magpie.ctxDays", String(value));
      } catch {}
    },
    page: null,
    headActs: null,
    body: null,
    renderers: {},
    loadSeq: 0,
    leaveHooks: [],
    registerLeave(fn) {
      if (typeof fn === "function") hub.leaveHooks.push(fn);
    },
    isActive() {
      return !!(hub.page && !hub.page.hidden);
    },
    async busy(button, fn) {
      if (button?.disabled) return;
      if (button) button.disabled = true;
      try {
        return await fn();
      } finally {
        if (button) button.disabled = false;
      }
    },
    fmtK,
    fmtPct,
    btn,
    tag,
    PART_COLORS,
    picker(label, choices, value, changed) {
      const menu = magpie.ui.menu(choices.map(([v, name]) => ({ v, name })), value, label, (v) => {
        menu.value = v;
        changed?.(v);
      });
      menu.setAttribute("aria-label", label);
      menu.setAttribute("aria-haspopup", "menu");
      menu.classList.add("ch-picker");
      menu.value = value;
      return menu;
    },
    setTab(id, opts) {
      if (!parents.has(id)) id = "review";
      for (const fn of hub.leaveHooks) { try { fn(); } catch {} }
      hub.tab = id;
      hub.returnTask = opts?.returnTask;
      try { localStorage.setItem("magpie.contextHubTab", parents.get(id)); } catch {}
      hub.drawTabs();
      if (hub.isActive()) hub.loadActive(opts);
    },
    drawTabs() {
      if (!hub.page) return;
      const strip = hub.page.querySelector(".lib-tabs");
      if (!strip) return;
      strip.setAttribute("aria-label", t("Context"));
      strip.replaceChildren();
      for (const [id, label] of TABS) {
        const selected = id === parents.get(hub.tab);
        const b = el("button", "opt" + (selected ? " on" : ""), t(label));
        b.type = "button";
        b.dataset.tab = id;
        b.setAttribute("role", "tab");
        b.setAttribute("aria-selected", String(selected));
        b.onclick = () => {
          if (hub.tab === id) return;
          hub.setTab(id);
        };
        strip.append(b);
      }
      if (typeof slide === "function") slide(strip, "ctxHubTabs");
      if (typeof navSubs === "function") navSubs();
    },
    async loadActive(opts) {
      if (!hub.body || !hub.isActive()) return;
      // Never destroy a form or invalidate an in-flight mutation on a background tick.
      if (opts?.quiet && hub.tab !== "window") return;
      const seq = ++hub.loadSeq;
      const parent = parents.get(hub.tab);
      const back = hub.page.querySelector(".ch-back");
      back.replaceChildren();
      if (hub.returnTask) back.append(btn("← " + t("Reviewed task"), "", e => hub.setTab("review", { reviewTask: hub.returnTask, restoreTop: scrollOnPurpose(e) ? 0 : null })));
      else if (parent !== hub.tab) back.append(btn("← " + t(TABS.find(([id]) => id === parent)[1]), "", () => hub.setTab(parent)));
      const stale = () => seq !== hub.loadSeq || !hub.isActive();
      if (!opts?.quiet && hub.headActs) hub.headActs.replaceChildren();
      const fn = hub.renderers[hub.tab];
      if (!fn) {
        hub.body.replaceChildren(el("div", "ch-empty", t("Loading…")));
        return;
      }
      try {
        await fn(hub.body, hub.headActs, { ...(opts || {}), stale });
      } catch (e) {
        if (!stale()) {
          hub.body.replaceChildren(el("div", "ch-empty", String(e?.message || e)));
        }
      }
    },
  };

  try {
    const saved = localStorage.getItem("magpie.contextHubTab");
    if (saved && TABS.some(([k]) => k === saved)) hub.tab = saved;
    const d = Number(localStorage.getItem("magpie.contextHubDays") || localStorage.getItem("magpie.ctxDays"));
    if (d === 1 || d === 7 || d === 30) hub.days = d;
  } catch {}

  // A link is consumed on the first open only. Subsequent visits keep the
  // reader's selection, even if the window still has its original URL.
  let destination;
  magpie.plugin("context", (ctx) => {
    ctx.slots.add("page", {
      key: "context",
      title: "Context",
      html: `
        <div class="ch-head">
          <div class="segs lib-tabs" role="tablist"></div>
          <div class="ch-back"></div>
          <div class="ch-headacts" id="ctxHubActs"></div>
        </div>
        <div class="ch-body" id="ctxHubBody"></div>
      `,
      mount(main) {
        hub.page = main;
        if (mode === "window" && !featuresOff.has("context")) {
          const tab = params.get("tab");
          const old = params.get("view") === "usage" && tab === "context";
          if (old || params.get("view") === "context" && tab === "window") {
            destination = { agent: params.get("agent"), session: params.get("session"),
              requestID: params.get("requestID") || params.get("request") || params.get("id"), time: params.get("time") };
          } else if (params.get("view") === "context" && parents.has(tab)) hub.tab = tab;
        }
        hub.headActs = main.querySelector("#ctxHubActs");
        hub.body = main.querySelector("#ctxHubBody");
        if (typeof NAV_SUBS === "object" && NAV_SUBS) {
          NAV_SUBS.context = () => main.querySelector(".lib-tabs");
        }
        hub.drawTabs();
      },
      async diagnose(target) {
        if (featuresOff.has("context")) return;
        if (hub.isActive()) return hub.setTab("window", target);
        destination = target;
        try { await show("context"); }
        finally { if (destination === target) destination = null; }
      },
      open() {
        const target = destination;
        destination = null;
        if (target) hub.tab = "window";
        hub.drawTabs();
        return hub.loadActive(target);
      },
      refresh() {
        return hub.loadActive({ quiet: true });
      },
      reload() {
        return hub.loadActive({ force: true });
      },
      relang() {
        hub.drawTabs();
        return hub.loadActive();
      },
      leave() {
        hub.returnTask = null;
        hub.loadSeq++;
        for (const fn of hub.leaveHooks) { try { fn(); } catch {} }
      },
    });
  });
})();
