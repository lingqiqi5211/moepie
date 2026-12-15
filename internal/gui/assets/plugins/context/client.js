// Context Hub shell: mounts the standalone Context page with 5 sub-tabs
// (Review · Memory · Organize · Tune · Clean) and hooks into NAV_SUBS so the
// sidebar renders nested sub-navigation automatically with zero app.js bloat.
(() => {
  const TABS = [
    ["review", "Hub Review"],
    ["memory", "Memory"],
    ["organize", "Organize"],
    ["tune", "Hub Tune"],
    ["clean", "Clean"],
  ];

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
    setTab(id, opts) {
      if (!TABS.some(([k]) => k === id)) id = "review";
      for (const fn of hub.leaveHooks) { try { fn(); } catch {} }
      hub.tab = id;
      try { localStorage.setItem("magpie.contextHubTab", id); } catch {}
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
        const b = el("button", "opt" + (id === hub.tab ? " on" : ""), t(label));
        b.type = "button";
        b.dataset.tab = id;
        b.setAttribute("role", "tab");
        b.setAttribute("aria-selected", String(id === hub.tab));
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
      const seq = ++hub.loadSeq;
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
    const d = Number(localStorage.getItem("magpie.contextHubDays"));
    if (d === 1 || d === 7 || d === 30) hub.days = d;
  } catch {}

  magpie.plugin("context", (ctx) => {
    ctx.slots.add("page", {
      key: "context",
      title: "Context",
      html: `
        <div class="ch-head">
          <div class="segs lib-tabs" role="tablist"></div>
          <div class="ch-headacts" id="ctxHubActs"></div>
        </div>
        <div class="ch-body" id="ctxHubBody"></div>
      `,
      mount(main) {
        hub.page = main;
        hub.headActs = main.querySelector("#ctxHubActs");
        hub.body = main.querySelector("#ctxHubBody");
        if (typeof NAV_SUBS === "object" && NAV_SUBS) {
          NAV_SUBS.context = () => main.querySelector(".lib-tabs");
        }
        hub.drawTabs();
      },
      open() {
        hub.drawTabs();
        return hub.loadActive();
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
        hub.loadSeq++;
        for (const fn of hub.leaveHooks) { try { fn(); } catch {} }
      },
    });
  });
})();
