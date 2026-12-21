// The Usage page's code (client.js has its markup and hooks): run after
// app.js, whose helpers and state it shares, and before start.js shows the
// first page.
let usageHidOpen = false; // the hidden agents shown under their line

function ownWhy() {
  return t("Requests magpie made by itself, not an agent: a routing group's classifier, a web search or an image description. They count against the key or account like any other request.");
}
function ownBadge() {
  const b = el("span", "own-badge", t("magpie's own"));
  b.title = ownWhy();
  return b;
}

// What was read back from the archive, by "<date>/<id>": the archive's
// copy, or {busy} while it is read, or {error}. The last 20 are kept: each
// can hold two bodies of 256 KB.
const archivedCalls = new Map();
function keepArchived(name, got) {
  archivedCalls.delete(name);
  if (archivedCalls.size >= 20) archivedCalls.delete(archivedCalls.keys().next().value);
  archivedCalls.set(name, got);
}

function headersPanel(label, first, headers) {
  const panel = el("section", "call-body");
  const head = el("div", "call-body-head");
  const lines = [first, ...Object.keys(headers || {}).sort().flatMap((k) => headers[k].map((v) => `${k}: ${v}`))].filter(Boolean);
  head.append(el("span", "call-body-label", label), el("span", "grow"), copyBtn(lines.join("\n"), label));
  const pre = el("pre");
  pre.append(el("code", "", lines.join("\n")));
  panel.append(head, pre);
  return panel;
}

// The archived file, whole, however large: to the browser in magpie web,
// to Downloads in the app (#447).
async function downloadArchive(name, b) {
  const [date, aid] = name.split("/");
  const q = `date=${encodeURIComponent(date)}&id=${encodeURIComponent(aid)}`;
  if (web) {
    const a = el("a");
    Object.assign(el("a"), { href: "api/archive/file?" + q, download: "" }).click();
    return;
  }
  b.classList.add("busy");
  b.disabled = true;
  try {
    const r = await api("archive/export?" + q, {});
    status(t("Saved to {path}", { path: r.path }), "ok");
  } catch (e) {
    status(t(e.message), "err");
  } finally {
    b.classList.remove("busy");
    b.disabled = false;
  }
}

// one body read back from the archive: shown, or, past 256 KB, only its
// size — the server leaves it out — for the file to be downloaded whole
function archiveBodyPanel(label, part, id, key = id) {
  if (part.omitted) {
    const panel = el("section", "call-body");
    const head = el("div", "call-body-head");
    head.append(el("span", "call-body-label", t(label)), el("span", "call-body-count", fmtBytes(part.size)));
    panel.append(head, el("p", "call-archive-big", t("Too long to show here. Download the archive to read it whole.")));
    return panel;
  }
  // cut where the archive stops: its limit, or 256 KB in one from before #447
  const cut = part.truncated && (part.size ? t("first {n} of {size}", { n: fmtBytes(new Blob([part.body]).size), size: fmtBytes(part.size) }) : true);
  return callBodyPanel(label, part.body, cut, id, key);
}

// A call the archive kept, by "<date>/<id>": read back when asked, and its
// file downloaded, drawn again by redraw as it is read — under a request's
// row on the Usage page, and under a Routing trace's (plugins/routing draws
// it once this file has loaded).
function archivePanel(name, id, redraw) {
  const box = el("section", "call-archive");
  const [date, aid] = name.split("/");
  const got = archivedCalls.get(name);
  const head = el("div", "call-body-head");
  head.append(el("span", "call-body-label", t("Request archive")), el("code", "call-archive-id", name), el("span", "grow"));
  box.append(head);
  const dl = el("button", "text call-archive-dl", t("Download"));
  dl.onclick = (ev) => { ev.stopPropagation(); downloadArchive(name, dl); };
  if (!got || got.busy || got.error) {
    const b = el("button", "text", t(got?.busy ? "Fetching…" : "Fetch from archive"));
    b.disabled = !!got?.busy;
    b.onclick = (ev) => {
      ev.stopPropagation();
      keepArchived(name, { busy: true });
      redraw();
      api(`archive?date=${encodeURIComponent(date)}&id=${encodeURIComponent(aid)}`)
        .then((a) => keepArchived(name, a))
        .catch((e) => keepArchived(name, { error: t(e.message) }))
        .finally(redraw);
    };
    head.append(b);
    if (got?.error) box.append(el("div", "call-archive-err", got.error));
    else head.append(dl); // one not in the bucket has nothing to download
    return box;
  }
  head.append(el("span", "call-body-truncated call-archive-note", t("Secrets taken out")), dl);
  if (got.large) {
    box.append(el("p", "call-archive-big", t("This archive is {size}, too large to show here. Download it to read it.", { size: got.bytes > 0 ? fmtBytes(got.bytes) : t("very large") })));
    return box;
  }
  const grid = el("div", "call-details");
  grid.append(
    headersPanel(t("Request Headers"), `${got.request.method || ""} ${got.request.path || ""}`.trim(), got.request.headers),
    headersPanel(t("Response Headers"), got.response.status ? `HTTP ${got.response.status}` : "", got.response.headers),
    archiveBodyPanel("Request Body", got.request, undefined, id + "|archive|req"),
    archiveBodyPanel("Response Body", got.response, id + "|archive"),
  );
  box.append(grid);
  return box;
}

const PERIODS = [["today", "Today"], ["7d", "7 days"], ["30d", "30 days"], ["all", "All"]];
const USAGE_SOURCES = [["all", "Combined"], ["gateway", "Gateway"], ["direct", "Direct"]];
let usageSource = "all";
try {
  const savedSrc = localStorage.getItem("magpie.usageSource");
  if (savedSrc === "all" || savedSrc === "gateway" || savedSrc === "direct") usageSource = savedSrc;
} catch {}
const usageSourceQ = () => "&source=" + encodeURIComponent(usageSource);

// The reader's time zone, which magpie reads the period's days, the chart's
// hours and a picked day in: magpie web may be read from another zone than
// the computer's, whose days put a call at 9:00 in UTC+8 under 1:00 (Outvi V
// on Discord). None, and magpie reads its own.
function usageZone() {
  try { return Intl.DateTimeFormat().resolvedOptions().timeZone || ""; } catch { return ""; }
}
const usageZoneQ = () => (usageZone() ? "&tz=" + encodeURIComponent(usageZone()) : "");

// asked: the reader opened the page, so a Claude account's usage is read
// at once, by running Claude Code's own /usage, rather than when its last
// reading is due (every 5 to 15 minutes, at random, once Claude Code was used).
// The Overview's reads share one count: only the newest draws, and only for the
// period and tab the page is on, whether a pick or the timer asked for it.
let usageRead = 0;
async function loadUsage(asked) {
  renderUsageTab();
  renderUsageEvery(); // the refresh's tooltip says what it reads on this tab
  // only the Overview shows the allowances: the page opened on another
  // tab asks no vendor, nor reads their history, beside its own read and
  // the page's way in (#4064)
  if (asked && usageTab === "usage") quotasOpened();
  if (usageTab === "sessions") return loadSessions();
  if (usageTab === "requests") return loadLedger(asked && ledger && ledgerWant === ledParams({ offset: ledOffset, limit: LED_PAGE }) ? "open" : false);
  if (usageTab === "context") return window.loadContext?.();
  // the figures on hand are this period's: opened again (its tab pressed
  // while on it, the Overview's tab) they stay, and are read again behind
  // them as the timer reads them, so the page neither empties nor moves
  // (jiabubu on Discord)
  if (asked && usage && usageFor === usageKey() && !$("#view-usage").classList.contains("loading")) return refreshUsage();
  renderUsageLoading();
  if (!asked) loadQuotas();
  const p = period, k = usageKey(), read = ++usageRead;
  const srcQ = typeof usageSourceQ === "function" ? usageSourceQ() : "";
  const next = await api("usage?period=" + encodeURIComponent(p) + srcQ + usageZoneQ());
  if (read !== usageRead || view !== "usage" || usageTab !== "usage" || k !== usageKey()) return;
  usage = next; usageFor = k;
  renderUsage();
}
// usageFor: the period, source and zone the figures on hand (usage) were read for
let usageFor = "";
const usageKey = () => period + (typeof usageSourceQ === "function" ? usageSourceQ() : "") + usageZoneQ();
// A read past a moment shows as one: the refresh turns (on the Overview each
// card's with it), and nothing on the page is taken out (jiabubu on Discord)
const readingN = new WeakMap();
function usageReading(p, box) {
  let on = false;
  const tm = setTimeout(() => { on = true; readingN.set(box, (readingN.get(box) || 0) + 1); box.classList.add("reading"); }, 200);
  const done = () => {
    clearTimeout(tm);
    if (!on) return;
    const n = readingN.get(box) - 1;
    readingN.set(box, n);
    if (!n) box.classList.remove("reading");
  };
  p.then(done, done);
}
// the allowances' whole read (loadQuotas, app.js)
function quotaReading(p) {
  const b = $("#subscriptionUsage");
  if (b) usageReading(p, b);
}

// the period picker, in the page's head, for the Overview and Requests
function renderPeriod(loading) {
  const seg = $("#period");
  seg.replaceChildren();
  for (const [id, name] of PERIODS) {
    const b = el("button", "opt" + (id === period ? " on" : ""), t(name));
    b.disabled = !!loading;
    b.onclick = () => { for (const x of seg.querySelectorAll(".opt")) x.classList.toggle("on", x === b); slide(seg, "period"); pickPeriod(id); };
    seg.append(b);
  }
  // days of the reader's own (#1492): the last opt names them once picked,
  // and opens the range menu to pick them, or others
  const range = periodDays(period);
  const b = el("button", "opt range-opt" + (range ? " on" : ""));
  b.type = "button";
  b.disabled = !!loading;
  b.setAttribute("aria-haspopup", "dialog");
  b.setAttribute("aria-expanded", "false");
  b.setAttribute("aria-label", range ? t("Days picked: {days}", { days: rangeName(range) }) : t("Pick days"));
  b.append(svg("M3 4.5h10v8.5H3zM3 7h10M5.5 3v3M10.5 3v3", 12, 1.4), el("span", "", range ? rangeName(range) : t("Custom")));
  if (range) b.title = t("Days picked: {days}", { days: rangeName(range) });
  b.onclick = () => {
    if (b.classList.contains("open")) return closeProtoMenu();
    // on a phone the strip is hidden behind the head's menu, which opens it
    openRangeMenu(b.offsetParent ? b : $("#usageRangeMenu"), range, (from, to) => {
      for (const x of seg.querySelectorAll(".opt")) x.classList.toggle("on", x === b);
      b.lastChild.textContent = rangeName({ from, to });
      b.title = t("Days picked: {days}", { days: rangeName({ from, to }) });
      b.setAttribute("aria-label", b.title);
      slide(seg, "period");
      pickPeriod(from + ".." + to);
    });
  };
  seg.append(b);
  slide(seg, "period");
}

// On a phone the head's period, Sessions' range and Context's days are
// one menu, "7 days ⌄", over whichever of them the tab shows, so the tabs
// are the head's one strip there (app.css hides the strips). It follows
// that strip as each tab redraws its own, and a pick clicks the strip's
// option, so every choice keeps the one handler it has.
{
  const b = $("#usageRangeMenu");
  const strips = ["#period", "#sessRange", "#ctxRange"].map((q) => $(q));
  const shown = () => {
    const box = strips.find((x) => !x.hidden);
    const seg = box && (box.matches(".segs") ? box : box.querySelector(".segs"));
    return seg ? [...seg.querySelectorAll(":scope > .opt")] : [];
  };
  const draw = () => {
    const opts = shown();
    b.hidden = !opts.length;
    if (!opts.length) return;
    const on = opts.find((o) => o.classList.contains("on")) || opts[0];
    b.disabled = opts.every((o) => o.disabled);
    b.replaceChildren(el("span", "", on.textContent.trim()), svg(CHEV, 11, 1.8));
  };
  b.onclick = (e) => {
    e.stopPropagation();
    if (b.classList.contains("open")) return closeProtoMenu();
    const opts = shown();
    const on = opts.findIndex((o) => o.classList.contains("on"));
    openProtoMenu(b, opts.map((o, i) => ({ v: String(i), name: o.textContent.trim(), literalName: true, note: "" })), String(on), (v) => opts[+v]?.click(), "Time range", "sess-menu");
  };
  const watch = new MutationObserver(draw);
  for (const x of strips) watch.observe(x, { childList: true, subtree: true, characterData: true, attributes: true, attributeFilter: ["class", "hidden", "disabled"] });
  draw();
}

function pickPeriod(id) {
  period = id; ledDay = ""; ledOffset = 0;
  loadUsage().catch((e) => status(e.message, "err"));
}
// switchUsageSource switches All / Gateway / Direct smoothly in-place without
// flashing loading skeletons or reloading subscription quotas.
async function switchUsageSource(id) {
  usageSource = id;
  try { localStorage.setItem("magpie.usageSource", id); } catch {}
  const p = period, k = usageKey(), read = ++usageRead;
  const req = api("usage?period=" + encodeURIComponent(p) + usageSourceQ() + usageZoneQ());
  usageReading(req, $("#usageReload"));
  const next = await req;
  if (read !== usageRead || view !== "usage" || usageTab !== "usage" || k !== usageKey()) return;
  usage = next; usageFor = k;
  renderUsage();
}
function renderUsageSource(loading) {
  const seg = $("#usageSource");
  if (!seg) return;
  seg.hidden = usageTab !== "usage";
  seg.replaceChildren();
  for (const [id, name] of USAGE_SOURCES) {
    const b = el("button", "opt" + (id === usageSource ? " on" : ""), t(name));
    b.type = "button";
    b.disabled = !!loading;
    b.onclick = () => {
      if (id === usageSource) return;
      for (const x of seg.querySelectorAll(".opt")) x.classList.toggle("on", x === b);
      slide(seg, "usageSource");
      switchUsageSource(id).catch((e) => status(e.message, "err"));
    };
    seg.append(b);
  }
  slide(seg, "usageSource");
}

const dayKeyOf = (d) => `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;
// rangeName says picked days short: "Oct 1 – Oct 7", the year only when it
// isn't this one, one day alone as itself
function rangeName({ from, to }) {
  const year = new Date().getFullYear();
  const name = (k) => dayOfKey(k).toLocaleDateString(intlLang(), { month: "short", day: "numeric", ...(dayOfKey(k).getFullYear() !== year ? { year: "numeric" } : {}) });
  return from === to ? name(from) : name(from) + " – " + name(to);
}
// noCallsIn is what an empty page says of the period it is on
function noCallsIn(p) {
  if (periodDays(p)) return "No calls on the days picked.";
  return { today: "No calls today.", "7d": "No calls in the last 7 days.", "30d": "No calls in the last 30 days.", all: "No calls yet." }[p] || "No calls yet.";
}

// openRangeMenu is the app's own menu for picking days (#1492): a few
// spans a click away, and a month to pick the first day on, then the last.
// Days after today can't be picked. choose gets the two days, in order.
function openRangeMenu(anchor, current, choose) {
  closeProtoMenu();
  const today = dayKeyOf(new Date());
  let start = null; // the first day clicked, waiting for the last
  let shown = dayOfKey(current?.to || today);
  shown = new Date(shown.getFullYear(), shown.getMonth(), 1, 12);
  const box = el("div", "pop proto-menu range-menu");
  box.setAttribute("role", "dialog");
  box.setAttribute("aria-label", t("Pick days"));
  const head = el("div", "pm-head");
  const quick = el("div", "rm-quick");
  const span = (from, to) => ({ from: dayKeyOf(from), to: dayKeyOf(to) });
  const now = new Date();
  now.setHours(12, 0, 0, 0);
  const back = (n) => { const d = new Date(now); d.setDate(d.getDate() - n); return d; };
  const quicks = [
    ["Yesterday", span(back(1), back(1))],
    ["This month", span(new Date(now.getFullYear(), now.getMonth(), 1, 12), now)],
    ["Last month", span(new Date(now.getFullYear(), now.getMonth() - 1, 1, 12), new Date(now.getFullYear(), now.getMonth(), 0, 12))],
    ["90 days", span(back(89), now)],
  ];
  for (const [name, r] of quicks) {
    const b = el("button", "rm-span" + (current && current.from === r.from && current.to === r.to ? " on" : ""), t(name));
    b.type = "button";
    b.title = rangeName(r);
    b.onclick = (e) => { e.stopPropagation(); closeProtoMenu(); choose(r.from, r.to); };
    quick.append(b);
  }
  const nav = el("div", "rm-nav");
  const prev = el("button", "rm-step"), next = el("button", "rm-step"), month = el("span", "rm-month");
  prev.type = next.type = "button";
  prev.setAttribute("aria-label", t("Previous month"));
  next.setAttribute("aria-label", t("Next month"));
  prev.append(svg("M10 4 6 8l4 4", 12, 1.6));
  next.append(svg("m6 4 4 4-4 4", 12, 1.6));
  nav.append(prev, month, next);
  const grid = el("div", "rm-grid");
  grid.setAttribute("role", "grid");
  box.append(head, quick, nav, grid);
  const draw = (focusDay) => {
    head.textContent = start ? t("Now the last day") : t("Pick the first day, then the last");
    month.textContent = shown.toLocaleDateString(intlLang(), { year: "numeric", month: "long" });
    next.disabled = dayKeyOf(new Date(shown.getFullYear(), shown.getMonth() + 1, 1, 12)) > today;
    const cells = [];
    // the weekdays, Monday first, as the app's weeks are
    for (let i = 0; i < 7; i++) cells.push(el("span", "rm-wd", new Date(2024, 0, 1 + i, 12).toLocaleDateString(intlLang(), { weekday: "narrow" })));
    const first = new Date(shown);
    const lead = (first.getDay() + 6) % 7;
    for (let i = 0; i < lead; i++) cells.push(el("span", "rm-pad"));
    const lo = start || current?.from, hi = start ? null : current?.to;
    for (let d = new Date(first); d.getMonth() === shown.getMonth(); d.setDate(d.getDate() + 1)) {
      const k = dayKeyOf(d);
      const b = el("button", "rm-day", String(d.getDate()));
      b.type = "button";
      b.dataset.day = k;
      b.setAttribute("aria-label", d.toLocaleDateString(intlLang(), { year: "numeric", month: "long", day: "numeric" }));
      if (k === today) b.classList.add("today");
      if (lo && (k === lo || k === hi)) b.classList.add("end");
      if (lo && hi && k > lo && k < hi) b.classList.add("in");
      b.disabled = k > today;
      b.onclick = (e) => {
        e.stopPropagation();
        if (!start) { start = k; draw(k); return; }
        const [from, to] = start <= k ? [start, k] : [k, start];
        closeProtoMenu();
        choose(from, to);
      };
      cells.push(b);
    }
    grid.replaceChildren(...cells);
    (focusDay && grid.querySelector(`[data-day="${focusDay}"]`))?.focus({ preventScroll: true });
  };
  const turn = (by) => (e) => { e.stopPropagation(); shown = new Date(shown.getFullYear(), shown.getMonth() + by, 1, 12); draw(); };
  prev.onclick = turn(-1);
  next.onclick = turn(1);
  draw();
  document.body.append(box);
  placeMenu(box, anchor);
  anchor.classList.add("open");
  anchor.setAttribute("aria-expanded", "true");
  const outside = (e) => { if (!box.contains(e.target) && !anchor.contains(e.target)) closeProtoMenu(); };
  const scroll = (e) => { if (scrollCloses(box, e)) closeProtoMenu(); };
  // Escape closes; arrows walk the days, a week up or down
  const keys = (e) => {
    if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); closeProtoMenu(); anchor.focus({ preventScroll: true }); return; }
    const at = document.activeElement?.dataset?.day;
    const by = { ArrowLeft: -1, ArrowRight: 1, ArrowUp: -7, ArrowDown: 7 }[e.key];
    if (!at || !by || !box.contains(document.activeElement)) return;
    e.preventDefault(); e.stopPropagation();
    const d = dayOfKey(at);
    d.setDate(d.getDate() + by);
    const k = dayKeyOf(d);
    if (k > today) return;
    if (d.getMonth() !== shown.getMonth() || d.getFullYear() !== shown.getFullYear()) shown = new Date(d.getFullYear(), d.getMonth(), 1, 12);
    draw(k);
  };
  document.addEventListener("mousedown", outside, true);
  document.addEventListener("keydown", keys, true);
  document.addEventListener("scroll", scroll, true);
  listenMenuResize();
  protoMenu = { box, anchor, outside, keys, scroll, done: null };
  (grid.querySelector(".rm-day.end") || grid.querySelector(".rm-day.today") || quick.firstChild).focus({ preventScroll: true });
}

function renderUsageLoading() {
  const view = $("#view-usage");
  view.classList.add("loading");
  view.setAttribute("aria-busy", "true");
  renderPeriod(true);
  renderUsageSource(true);
  $("#usageCost").replaceChildren();
  // cards drawn already stay as they are: the read of the allowances that
  // goes with every load (loadQuotas) draws them again once it answers.
  // Drawn here as well, every card and curve was built twice, the first
  // time inside the click that opened the page, so its motion stuttered
  // (_hii11 on Discord)
  if (!quotas || !$("#subscriptionUsage").hasChildNodes()) renderQuotas();
  const ov = $("#usageOv"), ovStrip = $("#usageOvStrip");
  if (ov && ovStrip) {
    ov.hidden = false;
    ovStrip.replaceChildren();
    for (let i = 0; i < 4; i++) {
      const tile = el("div", "usage-ov-tile loading-ov");
      tile.append(el("span", "skeleton sk-label"), el("span", "skeleton sk-number"), el("span", "skeleton sk-label"));
      ovStrip.append(tile);
    }
  }
  const stats = $("#stats");
  stats.hidden = true;
  stats.classList.remove("empty");
  stats.replaceChildren();
  const ua = $("#usageAnalytics");
  if (ua) ua.hidden = true;
  $("#usageAgentsHid").hidden = true;
  // the allowances' head is renderQuotas' alone: the quotas it heads are
  // still there while the period loads (#809, Hu9956: 用量界面红框这行会延迟几秒才会出现)
  for (const h of $$("#view-usage .row-head:not(#quotaHead, .plugin-panel > .row-head)")) h.hidden = true;
  $("#usageNote").textContent = "";
  $("#usageClear").hidden = true;
}

// costHead is the Usage head's sum: the cost at effective prices, or, when
// some of what it sums has no known price, how many beside it (#1856) — a
// total never reads as if those cost nothing — and with none priced, the
// count alone. note is that count in words ("" when everything was
// priced), title the tooltip.
function costHead(c, note, title) {
  const cost = $("#usageCost");
  cost.replaceChildren();
  cost.title = "";
  if (!c && !note) return;
  if (c) cost.append(el("b", "", "≈" + c));
  cost.append(el("span", note ? "unpriced" : "", note || t("effective prices")));
  cost.title = title;
}
// a request magpie sent a provider by itself to test it (SourceProbe)
const probeWhy = () => t("magpie sent this itself to test the provider (Test, Detect APIs or a model list), not for an agent. It is not counted in any total.");
const unpricedCalls = (n) => t(n === 1 ? "{n} call unpriced" : "{n} calls unpriced", { n: ledNum(n) });
const unpricedCallsWhy = (n) => n ? t(n === 1 ? "{n} call had no known price and is not counted" : "{n} calls had no known price and are not counted", { n }) : t("Estimated using effective model prices, including custom prices");
// renderCosts redraws whatever on the Usage page shows a cost, once the
// currency changes — the numbers alone, not the page around them, so a
// click on the setting never moves anything it isn't showing (#212)
function renderCosts() {
  if (usage) renderUsage();
  else renderUsageOverview();
  if (ledger && usageTab === "requests") renderLedger();
  if (sessions) renderSessions();
}
// sharedBalances (keyCards): the keys magpie found to read one account's
// balance (sharedBalance, the first one's name) as one card, the first's,
// with the keys it stands for (sharedKeys): mimi on Discord, a site's three
// keys each showing the account's $8.39 and its curve. Keys that read
// their own, or another account's, stay each its own.
function sharedBalances(list) {
  if (!list.some((q) => q.sharedBalance)) return list;
  const same = (a, b) => a.provider === b.provider && (a.from || "") === (b.from || "") && a.sharedBalance === b.sharedBalance;
  const out = [];
  for (const q of list) {
    if (!q.sharedBalance) { out.push(q); continue; }
    const of = list.filter((x) => x.sharedBalance && same(x, q));
    if (of[0] !== q) continue;
    out.push(of.length > 1 ? { ...q, sharedKeys: of.map((x) => x.user) } : q);
  }
  return out;
}
// beside such a card's key, how many more keys its balance is for, and on
// hover which
function sharedKeysNote(q) {
  const n = q.sharedKeys.length - 1;
  const s = el("span", "quota-of quota-shared", t(n === 1 ? "+1 key" : "+{n} keys", { n }));
  s.title = t("One balance for the account these keys share: {keys}", { keys: q.sharedKeys.join(", ") });
  return s;
}
// the keys' sum's tooltip: an account several keys share counted once
function keysSumTip(subs) {
  return subs.some((q) => q.sharedKeys) ? t("The balances added up, each account's once") : t("The {n} keys' balances added up", { n: subs.length });
}
// quotaWho is how an account's card names it (#1515): by the name the user
// gave it, the account beside it, else the account; and the key plan it
// stands in for (seat) when that isn't already its name. A team's GLM
// seats read as the user tells them apart, not as 31****36@qq.com.
// Keep an account's distinguishing workspace/org suffix (" · team · 1f81")
// visible as a non-shrinking badge when the leading email overflows.
function splitUserNode(cls, text, plan = "") {
  const s = el("span", cls);
  const parts = text.split(" · ");
  if (parts.length > 1) {
    const pLow = plan.trim().toLowerCase();
    const kept = pLow ? parts.slice(1).filter((seg) => seg.trim().toLowerCase() !== pLow) : parts.slice(1);
    if (kept.length) {
      s.classList.add("user-split");
      s.append(el("span", "user-base", parts[0]), el("span", "user-tail ws-pill", kept.join(" · ")));
    } else {
      s.textContent = parts[0];
    }
  } else s.textContent = text;
  s.title = text;
  return s;
}
function quotaWho(q) {
  const out = [];
  if (q.alias) {
    const a = el("span", "user quota-alias" + (q.named ? " own-name" : ""), q.alias);
    a.title = q.user ? q.alias + " · " + q.user : q.alias;
    out.push(a);
    if (q.user) out.push(splitUserNode("quota-of", q.user, q.plan || ""));
  } else if (q.user) {
    out.push(splitUserNode("user", q.user, q.plan || ""));
  }
  if (q.seat && q.seat !== q.alias) {
    const s = el("span", "quota-seat", "≡ " + q.seat);
    s.title = t("The same seat as the key plan {name}, shown once, on this account's card", { name: q.seat });
    out.push(s);
  } else if (q.seat) out[0].title += "\n" + t("The same seat as the key plan {name}, shown once, on this account's card", { name: q.seat });
  if (q.sharedKeys) out.push(sharedKeysNote(q));
  if (q.user || q.alias) out.push(hideAccounts.eye(q.user || q.alias, q.provider));
  return out;
}

function ownCalls(n) {
  return t("{n} by magpie itself", { n: fmtN(n) });
}
// The allowances' arrangement, picked in their head and kept: wide cards,
// a provider a row with its charts beside the meters, or columns. A card's
// accounts are upstream's: "All N accounts" under its head (quotaall.js),
// one in full and the others in brief where they are in the list.
const QUOTA_STYLES = [
  ["water", "Watermark fill", "22px fill + pace tick"],
  ["ring", "Crisp ring", "28px crisp SVG ring"],
  ["segs", "10-tick gauge", "10 vertical ticks"],
  ["slim", "Slim track", "Figure + 4px track"],
];
const QUOTA_CARD_PARTS = [
  ["pace", "Pace number"],
  ["whole", "Whole-window estimate"],
  ["cost", "Whole-window API price"],
  ["resets", "Resets"],
];
let quotaLayout = "multi";
let quotaStyle = "water";
let quotaDisplayPop = null;
let quotaAnimReason = "";
const quotaFilters = new Map(); // provider -> "all" | "active" | "standby"
try {
  if (localStorage.getItem("magpie.quotaLayout") === "wide") quotaLayout = "wide";
  const st = localStorage.getItem("magpie.quotaStyle");
  if (QUOTA_STYLES.some(([k]) => k === st)) quotaStyle = st;
} catch {}
function markQuotaAnim(reason) {
  quotaAnimReason = reason || "user";
}
window.markQuotaAnim = markQuotaAnim;
function setQuotaStyle(v) {
  if (!QUOTA_STYLES.some(([k]) => k === v) || v === quotaStyle) return;
  quotaStyle = v;
  try { localStorage.setItem("magpie.quotaStyle", v); } catch {}
  markQuotaAnim("style");
  renderQuotas();
}
addEventListener("storage", (e) => {
  if (e.key === "magpie.quotaStyle" && QUOTA_STYLES.some(([k]) => k === e.newValue) && e.newValue !== quotaStyle) {
    quotaStyle = e.newValue;
    markQuotaAnim("style");
    renderQuotas();
  }
});
let quotaPopGuardUntil = 0;
function closeQuotaDisplayPop(restoreFocus = false) {
  if (!quotaDisplayPop) return;
  const { box, anchor, off } = quotaDisplayPop;
  quotaDisplayPop = null;
  off();
  box.removeAttribute("id");
  anchor?.classList.remove("open");
  anchor?.setAttribute("aria-expanded", "false");
  if (restoreFocus) anchor?.focus?.({ preventScroll: true });
  if (!calm() && box.animate) {
    const a = box.animate([{ opacity: 1, transform: "none" }, { opacity: 0, transform: "translateY(-4px) scale(.97)" }], { duration: 120, easing: "ease-out" });
    a.onfinish = a.oncancel = () => box.remove();
  } else box.remove();
}
function syncQuotaDisplayChecks() {
  const pop = quotaDisplayPop?.box;
  if (!pop) return;
  const hidden = new Set(cardHide || []);
  for (const cb of pop.querySelectorAll("input[data-card-part]")) {
    cb.checked = !hidden.has(cb.dataset.cardPart);
  }
}
let cardHideSaveQ = Promise.resolve();
function toggleCardHidePart(part, show) {
  const prev = [...(cardHide || [])];
  const cur = new Set(prev);
  if (show) cur.delete(part); else cur.add(part);
  const next = QUOTA_CARD_PARTS.map(([v]) => v).filter((v) => cur.has(v));
  cardHide = next;
  if (state?.settings) state.settings = { ...state.settings, cardHide: next };
  quotaPopGuardUntil = performance.now() + 300;
  markQuotaAnim("details");
  renderQuotas();
  if (typeof savePrefs !== "function" || typeof prefsKeep !== "function") return;
  cardHideSaveQ = cardHideSaveQ.then(async () => {
    const latest = [...(cardHide || [])];
    if (!prefs) {
      // Never fall back to partial state.settings: posting prefsKeep on partial
      // settings would overwrite unrelated user preferences with empty defaults.
      prefs = await api("settings");
    }
    if (!prefs) throw new Error("Unable to load settings");
    await savePrefs({ ...prefsKeep(prefs), cardHide: latest });
  }).catch((err) => {
    const fallback = Array.isArray(prefs?.cardHide) ? [...prefs.cardHide] : prev;
    cardHide = fallback;
    if (state?.settings) state.settings = { ...state.settings, cardHide: fallback };
    syncQuotaDisplayChecks();
    renderQuotas();
    if (typeof status === "function" && err?.message) status(t(err.message), "err");
  });
}
function openQuotaDisplayPop(anchor) {
  closeProtoMenu?.();
  if (quotaDisplayPop) {
    const same = quotaDisplayPop.anchor === anchor;
    closeQuotaDisplayPop();
    if (same) return;
  }
  const r = anchor.getBoundingClientRect();
  if (r.bottom < 0 || r.top > window.innerHeight || !r.width) return;
  const box = el("div", "quota-display-pop");
  box.id = "quotaDisplayPop";
  box.setAttribute("role", "dialog");
  box.setAttribute("aria-label", t("Allowance meter style"));

  // Section 1: Meter style picker
  const sec1 = el("div", "qdp-sec");
  const head1 = el("div", "qdp-head");
  head1.append(el("b", "", t("Allowance meter style")));
  const grid = el("div", "qdp-styles");
  for (const [key, name, note] of QUOTA_STYLES) {
    const b = el("button", "qdp-style" + (quotaStyle === key ? " on" : ""));
    b.type = "button";
    b.dataset.style = key;
    b.setAttribute("aria-pressed", String(quotaStyle === key));
    b.append(el("b", "", t(name)), el("small", "", t(note)));
    b.onclick = (e) => {
      e.stopPropagation();
      for (const x of grid.querySelectorAll(".qdp-style")) {
        x.classList.toggle("on", x === b);
        x.setAttribute("aria-pressed", String(x === b));
      }
      quotaPopGuardUntil = performance.now() + 300;
      setQuotaStyle(key);
    };
    grid.append(b);
  }
  sec1.append(head1, grid);

  // Section 2: Upstream Theme 7A CardHide details
  const sec2 = el("div", "qdp-sec");
  const head2 = el("div", "qdp-head");
  head2.append(el("b", "", t("Shown on the cards")));
  const checks = el("div", "qdp-checks");
  for (const [part, label] of QUOTA_CARD_PARTS) {
    const lbl = el("label", "qdp-chk");
    const cb = el("input");
    cb.type = "checkbox";
    cb.dataset.cardPart = part;
    cb.checked = !(cardHide || []).includes(part);
    cb.onchange = () => toggleCardHidePart(part, cb.checked);
    lbl.append(cb, el("span", "", t(label)));
    checks.append(lbl);
  }
  sec2.append(head2, checks);
  box.append(sec1, sec2);

  document.body.append(box);
  const bw = Math.min(308, Math.max(240, window.innerWidth - 24));
  box.style.width = bw + "px";
  const left = Math.max(12, Math.min(r.right - bw, window.innerWidth - bw - 12));
  const top = Math.min(r.bottom + 6, Math.max(12, window.innerHeight - box.offsetHeight - 12));
  box.style.left = Math.round(left) + "px";
  box.style.top = Math.round(top) + "px";
  anchor.classList.add("open");
  anchor.setAttribute("aria-expanded", "true");
  if (!calm() && box.animate) {
    box.animate([{ opacity: 0, transform: "translateY(-6px) scale(.96)" }, { opacity: 1, transform: "none" }], { duration: 170, easing: "cubic-bezier(.22, 1, .36, 1)" });
  }
  (box.querySelector(".qdp-style.on") || box.querySelector("button, input"))?.focus({ preventScroll: true });
  const onDown = (ev) => {
    if (box.contains(ev.target) || anchor.contains(ev.target)) return;
    closeQuotaDisplayPop();
  };
  const onKey = (ev) => {
    if (ev.key === "Escape") {
      ev.preventDefault();
      ev.stopPropagation();
      closeQuotaDisplayPop(true);
    }
  };
  const onResize = () => closeQuotaDisplayPop();
  const onScroll = (ev) => {
    if (box.contains(ev.target) || performance.now() < quotaPopGuardUntil) return;
    closeQuotaDisplayPop();
  };
  addEventListener("pointerdown", onDown, true);
  addEventListener("keydown", onKey);
  addEventListener("resize", onResize);
  addEventListener("scroll", onScroll, true);
  quotaDisplayPop = {
    box, anchor,
    off: () => {
      removeEventListener("pointerdown", onDown, true);
      removeEventListener("keydown", onKey);
      removeEventListener("resize", onResize);
      removeEventListener("scroll", onScroll, true);
    },
  };
}
function renderQuotaLook() {
  const list = $("#subscriptionUsage");
  list.classList.toggle("wide", quotaLayout === "wide");
  list.classList.toggle("multi", quotaLayout !== "wide");
  for (const [k] of QUOTA_STYLES) list.classList.toggle("qs-" + k, quotaStyle === k);
  const segs = (id, shown, opts, cur, set) => {
    const box = $("#" + id);
    box.hidden = !shown;
    if (!shown) return;
    box.replaceChildren(...opts.map(([v, name, tip]) => {
      const b = el("button", "opt" + (v === cur ? " on" : ""), t(name));
      b.type = "button";
      b.title = t(tip);
      b.setAttribute("aria-pressed", String(v === cur));
      b.onclick = () => {
        if (v === cur) return;
        for (const x of box.querySelectorAll(".opt")) {
          x.classList.toggle("on", x === b);
          x.setAttribute("aria-pressed", String(x === b));
        }
        slide(box, id);
        set(v);
      };
      return b;
    }));
    slide(box, id);
  };
  segs("quotaLayout", !!quotas?.length, [["wide", "Wide cards", "A card a row, its charts beside the meters"], ["multi", "Columns", "Cards in columns, the charts under the meters"]],
    quotaLayout, (v) => {
      quotaLayout = v;
      try { localStorage.setItem("magpie.quotaLayout", v); } catch {}
      markQuotaAnim("layout");
      requestAnimationFrame(() => renderQuotas());
    });
  const sb = $("#quotaStyle");
  if (sb) {
    const hasWin = !!quotas?.some((q) => !q.error && q.windows?.length);
    sb.hidden = !hasWin;
    if (!hasWin && quotaDisplayPop) closeQuotaDisplayPop();
    if (hasWin) {
      const cur = QUOTA_STYLES.find(([k]) => k === quotaStyle) || QUOTA_STYLES[0];
      const hasHiddenParts = (cardHide || []).length > 0;
      sb.classList.toggle("set", quotaStyle !== "water" || hasHiddenParts);
      sb.classList.toggle("open", quotaDisplayPop?.anchor === sb);
      sb.setAttribute("aria-haspopup", "dialog");
      sb.setAttribute("aria-expanded", String(quotaDisplayPop?.anchor === sb));
      const badge = hasHiddenParts ? ` (${4 - (cardHide || []).length}/4)` : "";
      sb.replaceChildren(el("span", "", t("Display · {style}", { style: t(cur[1]) }) + badge), svg(CHEV, 11, 1.6));
      sb.title = t("Choose how allowance progress meters look on Usage");
      sb.onclick = (e) => {
        e.stopPropagation();
        openQuotaDisplayPop(sb);
      };
    }
  }
}

// The allowances' charts, a 360×116 box each: the plot from y 10 to 96,
// its axis at 111. One line over a light area, its text in the text's
// colour with a halo, never in the line's; each reading's value on hover,
// in strips wider than the marks.
const QV = { right: 354, top: 10, base: 96 };
// about how wide text is at 10px, to keep labels apart
const qvWidth = (s) => [...s].reduce((w, c) => w + (c.charCodeAt(0) > 0x2e7f ? 10 : 5.8), 0);
function qvText(g, x, y, text, anchor, cls) {
  const e = sv("text", { x: x.toFixed(1), y: y.toFixed(1), "text-anchor": anchor, class: cls });
  e.textContent = text;
  g.append(e);
  return e;
}
// a round top for a scale, a little over its most
function qvNice(v) {
  if (!(v > 0)) return 1;
  const p = 10 ** Math.floor(Math.log10(v));
  return [1, 1.2, 1.5, 2, 2.5, 3, 4, 5, 6, 8, 10].find((m) => m * p >= v - 1e-9) * p;
}
// qvFrame: the box's scales from..to across, 0..max up, and its grid, the
// plot starting where its widest tick label leaves room
function qvFrame(label, from, to, max, tick) {
  const g = sv("svg", { viewBox: "0 0 360 116", class: "qc-plot qv", role: "img", "aria-label": label });
  const ticks = [0, max / 2, max].map((v) => [v, v ? tick(v) : "0"]);
  const left = Math.max(32, 8 + Math.max(...ticks.map(([, s]) => qvWidth(s))));
  const X = (at) => left + ((at - from) / (to - from || 1)) * (QV.right - left);
  const Y = (v) => QV.base - (Math.max(0, Math.min(max, v)) / max) * (QV.base - QV.top);
  for (const [v, s] of ticks) {
    g.append(sv("line", { x1: left, x2: QV.right, y1: Y(v), y2: Y(v), class: "qc-grid" + (v ? "" : " qv-zero") }));
    qvText(g, left - 6, Y(v) + 3, s, "end", "qv-t");
  }
  return { g, X, Y, left };
}
// the axis: labels {x, text, keep} under the plot, kept ones first; one in
// the way of a label already placed gives way
function qvAxis(f, labels) {
  const axis = sv("g", { class: "qc-axis" }), placed = [];
  for (const l of [...labels.filter((l) => l.keep), ...labels.filter((l) => !l.keep)]) {
    const w = qvWidth(l.text), from = Math.min(Math.max(l.x - w / 2, f.left - 4), QV.right + 4 - w);
    if (placed.some((p) => from < p.to + 8 && p.from < from + w + 8)) continue;
    placed.push({ ...l, from, to: from + w });
  }
  placed.sort((a, b) => a.from - b.from);
  for (const p of placed) qvText(axis, p.from, 111, p.text, "start", "qv-t" + (p.keep ? " qv-keep" : ""));
  f.g.append(axis);
}
// strips from halfway to the reading before to halfway to the next, the
// first and last as wide outwards as in (a bar's whole width), each with
// its value; readings within a unit of each other share one
function qvHits(f, pts) {
  const xs = [];
  for (const p of pts) if (xs.length && p.x - xs.at(-1).x < 1) xs[xs.length - 1] = p; else xs.push(p);
  const out = (i, j) => (xs.length > 1 ? Math.max(6, Math.abs(xs[i].x - xs[j].x) / 2) : 6);
  xs.forEach((p, i) => {
    const l = i ? (p.x + xs[i - 1].x) / 2 : Math.max(f.left, p.x - out(0, 1)), r = i < xs.length - 1 ? (p.x + xs[i + 1].x) / 2 : Math.min(QV.right + 4, p.x + out(i, i - 1));
    const h = sv("rect", { x: l.toFixed(1), y: 6, width: Math.max(1, r - l).toFixed(1), height: 92, class: "qv-hit" });
    h.append(sv("title"));
    h.firstChild.textContent = p.tip;
    f.g.append(h);
  });
}
// a touch brings up no title: a tap on a strip shows its value over the
// chart until the next press elsewhere or a scroll
let qvTipEl = null;
function qvTip(hit) {
  qvTipOff();
  const tip = qvTipEl = el("div", "qv-tip", hit.querySelector("title").textContent);
  tip.setAttribute("role", "tooltip");
  document.body.append(tip);
  const a = hit.getBoundingClientRect(), b = tip.getBoundingClientRect();
  tip.style.left = Math.max(8, Math.min(a.left + a.width / 2 - b.width / 2, innerWidth - b.width - 8)) + "px";
  tip.style.top = Math.max(8, a.top - b.height - 4) + "px";
  hit.classList.add("on");
}
function qvTipOff() {
  qvTipEl?.remove();
  qvTipEl = null;
  for (const h of document.querySelectorAll(".qv-hit.on")) h.classList.remove("on");
}
document.addEventListener("pointerup", (e) => { const h = e.pointerType !== "mouse" && e.target.closest?.(".qv-hit"); if (h) qvTip(h); }, true);
document.addEventListener("pointerdown", (e) => { if (qvTipEl && !e.target.closest?.(".qv-hit")) qvTipOff(); }, true);
addEventListener("scroll", () => { if (qvTipEl) qvTipOff(); }, { capture: true, passive: true });
// qvLine: runs of {x, y}, each over its light area; the even pace; a
// dotted carry from the last reading on to proj {x, y, text}; now; the
// last reading marked
function qvLine(f, o) {
  if (o.pace) f.g.append(sv("line", { ...o.pace, class: "qc-even" }));
  if (o.now != null && o.now < QV.right - 2) f.g.append(sv("line", { x1: o.now, x2: o.now, y1: QV.top, y2: QV.base, class: "qc-now" }));
  for (const run of o.runs) {
    const d = run.map((p, i) => (i ? "L" : "M") + p.x.toFixed(1) + " " + p.y.toFixed(1)).join("") + (run.length < 2 ? "h0.01" : "");
    f.g.append(sv("path", { d: d + `L${run.at(-1).x.toFixed(1)} ${QV.base}L${run[0].x.toFixed(1)} ${QV.base}Z`, class: "qv-area" }));
    f.g.append(sv("path", { d, class: "qc-line", "data-name": o.name || "" }));
  }
  const n = o.runs.at(-1)?.at(-1);
  if (!n) return;
  if (o.proj) {
    const e = o.proj;
    f.g.append(sv("path", { d: `M${n.x.toFixed(1)} ${n.y.toFixed(1)}L${e.x.toFixed(1)} ${e.y.toFixed(1)}`, class: "qv-proj" }));
    f.g.append(sv("circle", { cx: e.x.toFixed(1), cy: e.y.toFixed(1), r: 3.5, class: "qv-end" }));
    const segs = [...o.runs, [n, e]].flatMap((r) => r.slice(1).map((p, i) => [r[i], p]));
    qvPlace(f, e, e.text, segs, "qv-v qv-proj-t");
  }
  f.g.append(sv("circle", { cx: n.x.toFixed(1), cy: n.y.toFixed(1), r: 4, class: "qv-dot" }));
}
// qvPlace: a label by point e, at the first of its places around it clear
// of the lines (segs, pairs of points) and inside the plot
function qvPlace(f, e, text, segs, cls) {
  const w = qvWidth(text), d = Math.max(w, 1);
  const box = ([x, y]) => [Math.min(Math.max(x, f.left), QV.right - w), Math.min(Math.max(y, 8), QV.base - 3)];
  const clear = ([x, y]) => segs.every(([a, b]) => {
    for (let i = 0; i <= 16; i++) {
      const px = a.x + ((b.x - a.x) * i) / 16, py = a.y + ((b.y - a.y) * i) / 16;
      if (px > x - 3 && px < x + w + 3 && py > y - 10 && py < y + 4) return false;
    }
    return true;
  });
  const at = [[e.x - d / 2, e.y - 10], [e.x - w - 8, e.y - 8], [e.x + 8, e.y - 8], [e.x - w - 8, e.y + 14], [e.x - d / 2, e.y + 18], [e.x - w - 10, e.y + 3.5], [e.x + 8, e.y + 14]].map(box);
  const [x, y] = at.find(clear) || at[0];
  return qvText(f.g, x, y, text, "start", cls);
}
function qvHead(title) {
  const head = el("div", "qc-head");
  head.append(el("span", "qc-title", title), el("span", "grow"));
  return head;
}
// a key to a line's look: "even pace" dashed, "at this pace" dotted
const qvKey = (cls, name) => { const k = el("span", "qv-key"); k.append(el("i", cls), t(name)); return k; };

// quotaChart: an account's longest window this cycle, what is left (or
// used, as the meters say) against an even pace, carried on at this pace
// (quotaEta) to where it runs out or to the reset; over "2 days", its
// shortest window's rises and falls. In Cycle a recorded cycle can be
// picked in its head, which the meters follow (quotaHistoryView).
function quotaChart(sub) {
  if (quotaRange === "off") return null;
  const lines = quotaLines(sub);
  if (!lines.length) return null;
  const box = el("div", "quota-curve");
  const key = usageAcctKey(sub);
  box.draw = () => {
    const now = Date.now(), two = quotaRange === "2d", H = 3600e3;
    const past = quotaPastCycles(lines, now), history = quotaHistoryView(sub, lines, now), picked = history?.picked;
    const shown = history?.shown || lines;
    const cyc = (l) => l.cycle || quotaCycle(l, now);
    const len = (l) => { const c = cyc(l); return c.reset != null ? c.reset - c.start : Infinity; };
    const L = picked ? shown.find((l) => l.name === past.line.name) || shown[0]
      : two ? shown.reduce((a, b) => (len(b) < len(a) ? b : a))
      : shown.reduce((a, b) => ((cyc(b).reset ?? 0) > (cyc(a).reset ?? 0) ? b : a));
    box.dataset.activeLine = L.name;
    const c = cyc(L);
    let [x0, x1] = picked ? [picked.start, picked.end] : two ? [now - 48 * H, now] : [c.start, c.reset ?? now];
    if (!(x1 > x0)) x0 = x1 - H;
    const V = (left) => (quotaLeft ? left : 100 - left);
    const say = (v) => t(quotaLeft ? "{n} left" : "{n} used", { n: Math.round(v) + "%" });
    const title = t(picked ? "{name} · past cycle" : two ? "{name} · last 2 days" : "{name} · this cycle", { name: L.label });
    const f = qvFrame(title, x0, x1, 100, (v) => v + "%");
    // the readings in the range, broken where the window began again; the
    // one before it carried to its edge
    const runs = [], hits = [];
    let prev = null;
    for (const p of L.points) {
      if (p.at > x1) break;
      const brk = prev && quotaCycleBreak(prev, p);
      if (p.at < x0) { prev = p; continue; }
      if (!runs.length || brk) runs.push([]);
      if (prev && prev.at < x0 && !brk && !runs.at(-1).length) runs.at(-1).push({ x: f.X(x0), y: f.Y(V(prev.left + ((p.left - prev.left) * (x0 - prev.at)) / (p.at - prev.at))) });
      const pt = { x: f.X(p.at), y: f.Y(V(p.left)) };
      runs.at(-1).push(pt);
      hits.push({ x: pt.x, tip: quotaTimeText(p.at, now) + " · " + say(V(p.left)) });
      prev = p;
    }
    let proj = null;
    const last = L.points.filter((p) => p.at <= x1).at(-1), eta = !picked && !two && c.reset != null && last && quotaEta(L, now);
    if (eta?.out && !eta.lasts) proj = { at: eta.out, left: 0, text: t("≈ {when} runs out", { when: quotaOutText(eta.out, now) }) };
    else if (eta && c.reset != null) {
      const left = eta.out ? (last.left * (eta.out - c.reset)) / (eta.out - last.at) : last.left;
      proj = { at: c.reset, left, text: t(quotaLeft ? "About {n} left at the reset" : "About {n} used at the reset", { n: Math.round(V(left)) + "%" }) };
    }
    const paced = !two && (picked || c.reset != null);
    if (runs.length) qvLine(f, { runs, name: L.name, now: !picked && !two ? f.X(now) : null,
      pace: paced ? { x1: f.X(x0), y1: f.Y(V(100)), x2: f.X(x1), y2: f.Y(V(0)) } : null,
      proj: proj && { x: f.X(proj.at), y: f.Y(V(proj.left)), text: proj.text } });
    const day = (at) => (picked ? quotaCycleDate(at) : quotaTimeText(at, now));
    qvAxis(f, two ? [{ x: f.X(x0), text: quotaTimeText(x0, now) }, { x: f.X(now - 24 * H), text: quotaTimeText(now - 24 * H, now) }, { x: f.X(now), text: t("Now"), keep: true }]
      : [{ x: f.X(x0), text: day(x0), keep: !!picked }, ...(picked ? [] : [{ x: f.X(now), text: t("Now"), keep: true }]), ...(x1 > now || picked ? [{ x: f.X(x1), text: day(x1), keep: !!picked }] : [])]);
    qvHits(f, hits);
    // to a screen reader: what is drawn, the latest reading, where it goes
    f.g.setAttribute("aria-label", [title, last && say(V(last.left)), proj?.text].filter(Boolean).join(" · "));
    // the head: what is drawn, the keys to its dashes and dots, the cycle
    const head = qvHead(title);
    if (paced) head.append(qvKey("qv-k-even", "Even pace"));
    if (proj) head.append(qvKey("qv-k-proj", "At this pace"));
    const range = el("button", "text qc-range", picked ? t("Past cycle") : t(two ? "2 days" : "Cycle"));
    range.type = "button";
    range.disabled = quotaRange !== "cycle" || !past.cycles.length;
    range.title = t("Choose a recorded cycle");
    range.setAttribute("aria-label", t("Choose a recorded cycle"));
    if (!range.disabled) range.append(svg(CHEV, 9, 1.6));
    range.onclick = (e) => {
      e.stopPropagation();
      if (range.classList.contains("open")) return closeProtoMenu();
      openProtoMenu(range, [{ v: "", name: "Cycle", note: "The current cycle, from the window's start to its reset" }, ...past.cycles.map((cy) => ({
        v: cy.id, name: quotaCycleDate(cy.start) + " – " + quotaCycleDate(cy.end), literalName: true, note: t("Recorded duration: {duration}", { duration: quotaCycleLength(cy) }),
      }))], picked?.id || "", (id) => { if (id) quotaCyclePicks.set(key, id); else quotaCyclePicks.delete(key); renderQuotas(); }, "Choose a recorded cycle", "sess-menu");
    };
    head.append(range);
    box.replaceChildren(head, f.g);
  };
  box.draw();
  return box;
}

// balanceChart: a balance as magpie read it (TJHHHH on Discord), over the
// range the allowances' charts have ("2 days", or all it has: two weeks),
// dotted on at its fitted pace to the day it runs out when that is no
// further off than twice what is shown; none with one reading only
function balanceChart(sub) {
  if (quotaRange === "off") return null;
  const tr = sub.balanceTrend;
  if (!(tr?.points?.length > 1)) return null;
  const pts = tr.points.map((p) => ({ at: Date.parse(p.at), v: p.amount }));
  const out = tr.runsOut ? Date.parse(tr.runsOut) : null;
  const box = el("div", "quota-curve balance-curve");
  box.draw = () => {
    const now = Date.now(), last = pts.at(-1);
    let x0 = quotaRange === "2d" ? now - 48 * 3600e3 : pts[0].at, x1 = now;
    if (!(x0 < now)) x0 = now - 3600e3;
    const ends = out > now && out - now <= 2 * (now - x0);
    if (ends) x1 = out;
    const top = qvNice(Math.max(...pts.filter((p) => p.at >= x0).map((p) => p.v), last.v));
    const amount = (v) => balanceAmount(sub, v).replace(/[.,]00(?!\d)/, "");
    const f = qvFrame(t("Balance over time"), x0, x1, top, amount);
    const run = [], hits = [];
    pts.forEach((p, i) => {
      if (p.at < x0 && pts[i + 1]?.at < x0) return;
      const pt = { x: f.X(Math.max(x0, p.at)), y: f.Y(p.v) };
      run.push(pt);
      hits.push({ x: pt.x, tip: quotaTimeText(p.at, now) + " · " + balanceAmount(sub, p.v) });
    });
    const runsOut = out > now ? t("Runs out {in} at this pace", { in: untilText(Math.max(out, now + 60e3)) }) : "";
    qvLine(f, { runs: [run], now: x1 > now ? f.X(now) : null, proj: ends ? { x: f.X(out), y: f.Y(0), text: t("Runs out") } : null });
    qvAxis(f, [{ x: f.X(x0), text: quotaTimeText(x0, now) }, { x: f.X(now), text: t("Now"), keep: true }, ...(ends ? [{ x: f.X(out), text: quotaTimeText(out, now), keep: true }] : [])]);
    qvHits(f, hits);
    const perDay = tr.perDay > 0 ? t("about {amount} a day", { amount: balanceAmount(sub, tr.perDay) }) : "";
    f.g.setAttribute("aria-label", [t("Balance over time"), balanceAmount(sub, last.v), perDay, runsOut].filter(Boolean).join(" · "));
    const head = qvHead(t("Balance over time"));
    if (ends) head.append(qvKey("qv-k-proj", "At this pace"));
    if (perDay) head.append(el("span", "qv-sub", perDay));
    const pace = el("span", "qc-range", runsOut);
    pace.title = out > now ? new Date(out).toLocaleString(intlLang()) : "";
    head.append(pace);
    box.replaceChildren(head, f.g);
  };
  box.draw();
  return box;
}

// creditChart: the credits (or money, in its unit's currency) one of an
// account's windows used each day of the period, as magpie counted them
// from its readings of the vendor's meter (#568): a thin bar a day, today's
// light as it is not over, the most and today's figures on them, and the
// dashed average of the days before today; a day before magpie first read
// it is not known rather than nothing. named: the window's name in the
// head, for a card with several.
function creditChart(daily, named) {
  const box = el("div", "credit-days");
  const { since, days, window: pool, unit } = daily;
  const by = new Map(days.map((d) => [d.day, d.used]));
  const key = (d) => `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;
  const today = new Date();
  today.setHours(12, 0, 0, 0);
  // the period's days, the first from when counting began for All, a
  // picked range's own (#1492), its last 120 at most
  const range = periodDays(period);
  const last = range ? dayOfKey(range.to) : today;
  let n = range ? Math.round((last - dayOfKey(range.from)) / 864e5) + 1 : { today: 1, "7d": 7, "30d": 30 }[period];
  if (!n) n = Math.round((today - new Date(since + "T12:00:00")) / 864e5) + 1;
  n = Math.min(120, Math.max(1, n));
  const list = [];
  for (let i = n - 1; i >= 0; i--) {
    const d = new Date(last);
    d.setDate(d.getDate() - i);
    list.push({ day: key(d), date: d, used: by.get(key(d)) || 0, known: key(d) >= since, today: key(d) === key(today) });
  }
  const num = (v) => { try { if (unit) return new Intl.NumberFormat(intlLang(), { style: "currency", currency: unit.toUpperCase() }).format(v); } catch {} return (Math.round(v * 100) / 100).toLocaleString(intlLang()); };
  const dayName = (d) => d.toLocaleDateString(intlLang(), { month: "short", day: "numeric" });
  const sum = list.reduce((a, d) => a + d.used, 0);
  const head = el("div", "cd-head");
  const name = el("span", "", t(unit ? "Spent per day" : "Credits used per day") + (named && pool ? " · " + t(pool) : ""));
  name.title = t("Counted from magpie's readings of the vendor's meter, since {date}: what is used while magpie isn't reading it is counted on the day it next does", { date: dayName(new Date(since + "T12:00:00")) });
  const total = n > 1 ? t("{n} in {days} days", { n: num(sum), days: n }) : range && range.to !== key(today) ? t("{n} on {date}", { n: num(sum), date: dayName(last) }) : t("{n} today", { n: num(sum) });
  head.append(name, el("b", "", total));
  box.append(head);
  // one day is its figure alone; bars from two days on, however few of
  // them were counted (the rest are slots)
  if (n > 1) {
    const before = list.filter((d) => d.known && !d.today), peak = Math.max(0, ...list.map((d) => d.used));
    const f = qvFrame(name.textContent, 0, n, qvNice(peak), (v) => num(v).replace(/[.,]00(?!\d)/, ""));
    const band = (QV.right - f.left) / n, bw = Math.max(1, Math.min(20, band - 2)), labels = [], tops = [];
    const most = before.reduce((a, d) => (d.used > (a?.used || 0) ? d : a), null), now = list.find((d) => d.today && d.known);
    let avgText = "";
    list.forEach((d, i) => {
      // a day's use, however little, stands 2 above the base
      const x = f.X(i) + (band - bw) / 2, y = d.used > 0 ? Math.min(f.Y(d.used), QV.base - 2) : f.Y(d.used), r = Math.min(4, bw / 2, QV.base - y), at = (v) => v.toFixed(1);
      if (!d.known) f.g.append(sv("line", { x1: x, x2: x + bw, y1: QV.base - 0.5, y2: QV.base - 0.5, class: "qv-unknown" }));
      else if (d.used > 0) f.g.append(sv("path", { d: `M${at(x)} ${QV.base}V${at(y + r)}Q${at(x)} ${at(y)} ${at(x + r)} ${at(y)}H${at(x + bw - r)}Q${at(x + bw)} ${at(y)} ${at(x + bw)} ${at(y + r)}V${QV.base}Z`, class: "qv-bar" + (d.today ? " today" : "") }));
      labels.push({ x: x + bw / 2, text: d.today ? t("Today") : d.date.toLocaleDateString(intlLang(), { month: "numeric", day: "numeric" }), keep: d.today });
      if (d.known && d.used > 0 && (d.today || d === most)) tops.push({ x: x + bw / 2, y: y - 5, text: num(d.used), today: d.today });
    });
    // the average of the days before today, its figure clear of the bars'
    if (before.length > 1) {
      const avg = before.reduce((a, d) => a + d.used, 0) / before.length, y = f.Y(avg), text = avgText = t("Daily average {n}", { n: num(avg) });
      f.g.append(sv("line", { x1: f.left, x2: QV.right, y1: y, y2: y, class: "qv-avg" }));
      const w = qvWidth(text), clash = (ty) => tops.some((p) => Math.abs(p.y - ty) < 11 && p.x + qvWidth(p.text) / 2 > QV.right - w - 4);
      qvText(f.g, QV.right, clash(y - 5) || y - 5 < QV.top ? y + 12 : y - 5, text, "end", "qv-v qv-avg-t");
    }
    // the most and today's figures, today's kept where they would meet
    tops.sort((a, b) => b.today - a.today).forEach((p, i, all) => {
      const w = qvWidth(p.text);
      if (i && Math.abs(p.x - all[0].x) < (w + qvWidth(all[0].text)) / 2 + 4 && Math.abs(p.y - all[0].y) < 11) return;
      qvText(f.g, Math.min(Math.max(p.x, f.left + w / 2), QV.right - w / 2), Math.max(QV.top + 2, p.y), p.text, "middle", "qv-v qv-top");
    });
    qvAxis(f, labels);
    qvHits(f, list.map((d, i) => ({ x: f.X(i) + band / 2, tip: !d.known ? t("{date}: not counted — magpie began counting on {since}", { date: dayName(d.date), since: dayName(new Date(since + "T12:00:00")) })
      : d.today ? t("{n} today", { n: num(d.used) }) : t(unit ? "{date}: {n} spent" : "{date}: {n} credits", { date: dayName(d.date), n: num(d.used) }) })));
    // to a screen reader: the sum, the most, today's and the average
    f.g.setAttribute("aria-label", [name.textContent, total, most?.used > 0 && t("Most on {date}: {n}", { date: dayName(most.date), n: num(most.used) }),
      now && t("{n} today", { n: num(now.used) }), avgText].filter(Boolean).join(" · "));
    box.append(f.g);
  }
  if (since > list[0].day) box.append(el("div", "cd-note", t("Counted since {date}", { date: dayName(new Date(since + "T12:00:00")) })));
  return box;
}
// Keep the last date and as many earlier dates as fit, without clipping their
// text. Visibility keeps each label aligned to its bar; resizing restores them.
function fitChartLabels() {
  const narrow = web && matchMedia("(max-width: 760px), (pointer: coarse) and (max-width: 1024px)").matches;
  for (const labels of document.querySelectorAll(".chart .labels")) {
    const spans = [...labels.children];
    for (const span of spans) span.style.visibility = "";
    if (!narrow || !labels.offsetWidth) continue;
    const box = labels.getBoundingClientRect();
    let right = box.right + 8;
    for (const span of spans.reverse()) {
      if (!span.textContent) continue;
      const range = document.createRange();
      range.selectNodeContents(span);
      const r = range.getBoundingClientRect();
      if (r.right + 8 > right + 1 || r.left < box.left - 1) span.style.visibility = "hidden";
      else right = r.left;
    }
  }
}
new ResizeObserver(fitChartLabels).observe($("#view-usage"));

// The Overview's lists — Agents, Models, Accounts, Gateway keys — each fold
// away under their heading (#2378: 日常看账号维度较多，都要拉到最底下), and
// stay folded across a reload (magpie.usageFolded, the folded ones' names).
let usageFolded = new Set();
try { usageFolded = new Set(JSON.parse(localStorage.getItem("magpie.usageFolded") || "[]")); } catch {}
const USAGE_FOLDS = { agents: ["usageAgents", "usageAgentsHid"], models: ["usageModels"], accounts: ["usageAccounts"], keys: ["usageKeys"] };
const USAGE_FOLD_TITLES = {
  agents: ["Show the agents", "Fold the agents away"],
  models: ["Show the models", "Fold the models away"],
  accounts: ["Show the accounts", "Fold the accounts away"],
  keys: ["Show the gateway keys", "Fold the gateway keys away"],
};
function mountUsageFolds() {
  for (const b of $$("#usagePane .row-head .fold[data-fold]")) {
    b.prepend(svg(CHEV_R, 11, 1.6));
    b.onclick = () => {
      const id = b.dataset.fold;
      if (usageFolded.has(id)) usageFolded.delete(id); else usageFolded.add(id);
      try { localStorage.setItem("magpie.usageFolded", JSON.stringify([...usageFolded])); } catch {}
      showUsageFolds();
      backToReader($("#view-usage"));
    };
  }
  showUsageFolds();
}
// a folded list is out of sight by its class, so the page's own hidden
// (no calls, no accounts) is left as it is
function showUsageFolds() {
  for (const b of $$("#usagePane .row-head .fold[data-fold]")) {
    const id = b.dataset.fold, folded = usageFolded.has(id);
    b.setAttribute("aria-expanded", String(!folded));
    b.title = t(USAGE_FOLD_TITLES[id][folded ? 0 : 1]);
    for (const box of USAGE_FOLDS[id]) $("#" + box)?.classList.toggle("folded", folded);
  }
}

// usageParts: a line of counts, each kept whole in a span of its own and
// " · " between them, where the line may wrap ("{a} in · {b} out" is two)
function usageParts(texts) {
  const out = [];
  for (const x of texts.flatMap((s) => s.split(" · "))) out.push(...(out.length ? [" · "] : []), el("span", "", x));
  return out;
}

// The Overview's token totals count what went in and out; the cache's
// tokens, read and written, can be counted in them too (#2378), as the
// Requests tab's total always has them. Kept as the reader left it
// (magpie.usageWithCache).
let usageWithCache = false;
try { usageWithCache = localStorage.getItem("magpie.usageWithCache") === "1"; } catch {}
const cacheOf = (x) => (x.cache_read || 0) + (x.cache_write || 0);
const usageTokens = (x) => tokensOf(x) + (usageWithCache ? cacheOf(x) : 0);
// the tokens tile's mode switch: a compact pop-up of the two ways to count
function usageTokensPick() {
  const b = el("button", "kpi-pick");
  b.type = "button";
  b.setAttribute("aria-haspopup", "menu");
  b.append(el("span", "", t(usageWithCache ? "With cache" : "Without cache")), svg(CHEV, 10, 1.6));
  b.title = t("Count the cache's tokens in the totals, or leave them out");
  b.onclick = (e) => {
    e.stopPropagation();
    if (b.classList.contains("open")) return closeProtoMenu();
    openProtoMenu(b, [
      { v: "", name: "Without cache", note: "Input and output" },
      { v: "1", name: "With cache", note: "Cache read and written counted too" },
    ], usageWithCache ? "1" : "", (v) => {
      usageWithCache = v === "1";
      try { localStorage.setItem("magpie.usageWithCache", usageWithCache ? "1" : "0"); } catch {}
      renderUsage();
    }, "Token totals", "sess-menu");
  };
  return b;
}

// Unified 4-card New API / codex2api dashboard icons (16x16 stroke paths).
const OV_ICO_COST = "M8 14A6 6 0 1 0 8 2a6 6 0 0 0 0 12ZM9.8 6.2a1.4 1.4 0 0 0-1.2-.7H7.5a1.3 1.3 0 0 0 0 2.6h1a1.3 1.3 0 0 1 0 2.6H7.2a1.4 1.4 0 0 1-1.2-.7M8 4.4v1.1m0 5.2v1.1";
const OV_ICO_TOK = "M8 2.2 2 5.4l6 3.2 6-3.2-6-3.2ZM2 8.2l6 3.2 6-3.2M2 11l6 3.2 6-3.2";
const OV_ICO_CACHE = "M8.8 2 3.2 8.8h4.5L7.1 14l5.7-6.8H8.3L8.8 2Z";
const OV_ICO_SPEED = "M8 9.2 10.6 6.6M2.7 12.2a6 6 0 1 1 10.6 0";
function ovIcon(d, cls) {
  const box = el("span", "ov-ico " + cls);
  box.setAttribute("aria-hidden", "true");
  box.append(svg(d, 13, 1.7));
  return box;
}

// Unified top 4-card overview dashboard (#usageOv) paired with the collapsible
// analytics card (#usageAnalytics) directly below it (above Allowances).
let usageMetric = "cost";
let usageDim = "models";
let usageAnalyticsFolded = false;
try {
  const m = localStorage.getItem("magpie.usageMetric");
  if (["cost", "tokens", "cache", "speed"].includes(m)) usageMetric = m;
  const d = localStorage.getItem("magpie.usageDim");
  if (["models", "agents", "accounts", "keys"].includes(d)) usageDim = d;
  usageAnalyticsFolded = localStorage.getItem("magpie.usageAnalyticsFolded") === "1";
} catch {}
let uaFoldAnim = null;
function applyUsageAnalyticsFold(animate = false) {
  const host = $("#usageAnalytics"), body = $("#uaBody"), btn = $("#uaToggle");
  if (host) host.classList.toggle("folded", usageAnalyticsFolded);
  if (btn) {
    btn.setAttribute("aria-expanded", String(!usageAnalyticsFolded));
    btn.title = t(usageAnalyticsFolded ? "Unfold" : "Collapse");
    const lbl = btn.querySelector(":scope > span");
    if (lbl) lbl.textContent = t(usageAnalyticsFolded ? "Unfold" : "Collapse");
    else btn.replaceChildren(el("span", "", t(usageAnalyticsFolded ? "Unfold" : "Collapse")), svg(CHEV, 11, 1.8));
    btn.onclick = () => setUsageAnalyticsFolded(!usageAnalyticsFolded);
  }
  if (!body) return;
  uaFoldAnim = null;
  for (const a of body.getAnimations?.() || []) if (a.id === "ua-fold") a.cancel();
  if (!animate || calm() || !body.animate) {
    body.hidden = usageAnalyticsFolded;
    body.style.overflow = "";
    return;
  }
  if (!usageAnalyticsFolded) {
    body.hidden = false;
    const h = body.scrollHeight;
    if (h > 0) {
      body.style.overflow = "hidden";
      const a = uaFoldAnim = body.animate([
        { height: "0px", opacity: 0, transform: "translateY(-6px)" },
        { height: h + "px", opacity: 1, transform: "none" },
      ], { duration: 240, easing: "cubic-bezier(.22, 1, .36, 1)", id: "ua-fold" });
      a.onfinish = a.oncancel = () => { if (uaFoldAnim === a) { uaFoldAnim = null; body.style.overflow = ""; } };
    }
  } else {
    const h = body.offsetHeight;
    if (h > 0) {
      body.style.overflow = "hidden";
      const a = uaFoldAnim = body.animate([
        { height: h + "px", opacity: 1, transform: "none" },
        { height: "0px", opacity: 0, transform: "translateY(-6px)" },
      ], { duration: 200, easing: "cubic-bezier(.4, 0, .2, 1)", id: "ua-fold" });
      a.onfinish = () => { if (uaFoldAnim === a) { uaFoldAnim = null; if (usageAnalyticsFolded) body.hidden = true; body.style.overflow = ""; } };
      a.oncancel = () => { if (uaFoldAnim === a) { uaFoldAnim = null; body.style.overflow = ""; } };
    } else body.hidden = true;
  }
}
function setUsageAnalyticsFolded(folded) {
  const changed = usageAnalyticsFolded !== !!folded;
  usageAnalyticsFolded = !!folded;
  try { localStorage.setItem("magpie.usageAnalyticsFolded", usageAnalyticsFolded ? "1" : "0"); } catch {}
  applyUsageAnalyticsFold(changed);
}
function setUsageMetric(m) {
  if (!["cost", "tokens", "cache", "speed"].includes(m)) return;
  usageMetric = m;
  try { localStorage.setItem("magpie.usageMetric", m); } catch {}
  if (usageAnalyticsFolded) setUsageAnalyticsFolded(false);
  if (usage) renderUsageAnalytics(usage);
}
function setUsageDim(d) {
  if (!["models", "agents", "accounts", "keys"].includes(d)) return;
  usageDim = d;
  try { localStorage.setItem("magpie.usageDim", d); } catch {}
  if (usageAnalyticsFolded) setUsageAnalyticsFolded(false);
  if (usage) renderUsageAnalytics(usage);
}
function ovSpeedOf(g) {
  if (!g?.decode_ms || g.decode_ms <= 0 || !g.decode_out) return 0;
  return g.decode_out / (g.decode_ms / 1000);
}
function ovTtftOf(g) {
  if (g?.ttft_p50_ms > 0) return g.ttft_p50_ms;
  if (g?.timed > 0 && g.ttft_ms > 0) return Math.round(g.ttft_ms / g.timed);
  return 0;
}
function renderUsageOverview() {
  const wrap = $("#usageOv"), strip = $("#usageOvStrip");
  if (!wrap || !strip) return;
  const u = usage;
  const hasCalls = !!(u && u.calls > 0);
  if (!hasCalls) {
    wrap.hidden = true;
    return;
  }
  wrap.hidden = false;
  strip.replaceChildren();
  const fmtMoney = (v) => fmtCost({ cost: v }) || (currency === "cny" && fx.rate > 0 ? "¥0" : "$0");

  // 1. Spend & calls (payg actual vs subscription vs direct local sessions)
  const b = u.billing || {};
  const hasPayg = (b.actual_calls || 0) > 0;
  const hasSub = (b.sub_calls || 0) > 0;
  const hasDirect = (b.direct_calls || 0) > 0;
  let costVal = fmtCost(u) || "—", costVal2 = "", costBase = [];
  if (usageSource === "direct") {
    costVal = fmtMoney(b.direct_value || u.cost || 0);
    costBase = [t("{n} direct calls", { n: fmtN(u.calls) })];
  } else if (hasPayg && (hasSub || hasDirect)) {
    costVal = t("Paid {v}", { v: fmtMoney(b.actual_cost) });
    const subParts = [];
    if (hasSub) subParts.push(t("Sub {v}", { v: fmtMoney(b.sub_value) }));
    if (hasDirect) subParts.push(t("Direct {v}", { v: fmtMoney(b.direct_value) }));
    costVal2 = subParts.join(" · ");
    costBase = [
      t("API {n}", { n: fmtN(b.actual_calls) }),
      hasSub ? t("Sub {n}", { n: fmtN(b.sub_calls) }) : "",
      hasDirect ? t("Direct {n}", { n: fmtN(b.direct_calls) }) : "",
    ].filter(Boolean);
  } else if (hasSub || hasDirect) {
    costVal = fmtMoney((b.sub_value || 0) + (b.direct_value || 0));
    if (hasSub && hasDirect) costVal2 = t("incl. direct {v}", { v: fmtMoney(b.direct_value) });
    costBase = [
      hasSub ? t("Sub {n}", { n: fmtN(b.sub_calls) }) : "",
      hasDirect ? t("Direct {n}", { n: fmtN(b.direct_calls) }) : "",
    ].filter(Boolean);
  } else {
    costVal = fmtCost(u) || "—";
  }
  const costTag = u.errors
    ? [t("{n} failed", { n: fmtN(u.errors) }), "bad"]
    : [t("{n} calls", { n: fmtN(u.calls) }), "muted"];
  const costSub = [
    ...costBase,
    !u.errors ? t("none failed") : "",
    u.retried ? t("{n} answered on a retry", { n: fmtN(u.retried) }) : "",
    u.unpriced ? t("{n} unpriced", { n: fmtN(u.unpriced) }) : "",
  ].filter(Boolean).join(" · ") || t("effective prices");
  const costTitle = u.unpriced ? unpricedCalls(u.unpriced) + "\n" + unpricedCallsWhy(u.unpriced) : "";

  // 2. Tokens (with interactive cache mode switch + reasoning count)
  const tokTotal = usageTokens(u);
  const tokSubParts = [
    t("{a} in · {b} out", { a: fmtN(u.input), b: fmtN(u.output) }),
    ...(usageWithCache && cacheOf(u) ? [t("{a} cache", { a: fmtN(cacheOf(u)) })] : []),
  ];
  const tokTitle = [ledNum(tokTotal), u.reasoning ? t("{n} reasoning", { n: ledNum(u.reasoning) }) + " (" + t("inside output") + ")" : ""].filter(Boolean).join(" · ");

  // 3. Prompt cache hit rate (savings badge + progress bar + write count)
  const hitRate = cacheHitOf(u);
  const hitPct = hitRate !== null ? (hitRate * 100).toFixed(1) + "%" : "—";
  const savedStr = u.cache_saved > 0 ? t("Saved {v}", { v: fmtMoney(u.cache_saved) }) : "";
  const cacheTag = savedStr ? [savedStr, "ok"] : (u.cache_read ? [t("{r} read", { r: fmtN(u.cache_read) }), "muted"] : null);
  const cacheVal2 = savedStr && u.cache_read ? t("{r} read", { r: fmtN(u.cache_read) }) : "";
  const cacheHasTraffic = hitRate !== null || !!(u.cache_read || u.cache_write);
  const cacheTitle = u.cache_write ? t("{n} written", { n: fmtN(u.cache_write) }) + cacheTTLs(u, fmtN) : "";

  // 4. Speed & TTFT (lead with clean tok/s + TTFT + P95 / timed count)
  const p50 = ovTtftOf(u), p95 = u.ttft_p95_ms || 0, tps = ovSpeedOf(u);
  const speedVal = tps > 0 ? Math.round(tps) + " t/s" : (p50 ? ledTook(p50) : "—");
  const speedVal2 = tps > 0 && p50 ? t("TTFT {ms}", { ms: ledTook(p50) }) : "";
  const speedTag = u.decode_n ? [t("{n} streamed", { n: fmtN(u.decode_n) }), "muted"] : null;
  const speedSub = (tps > 0 || p50)
    ? [p95 ? "P95 " + ledTook(p95) : "", u.timed ? t(u.timed === 1 ? "{k} timed reply" : "{k} timed replies", { k: fmtN(u.timed) }) : ""].filter(Boolean).join(" · ")
      || (u.decode_n ? t("{n} streamed", { n: fmtN(u.decode_n) }) : "")
    : t("No timed streamed replies yet");

  const buildTile = (cfg) => {
    const card = el("div", "usage-ov-tile");
    if (cfg.title) card.title = cfg.title;

    const l1 = el("div", "ov-l1");
    const title = el("span", "ov-title");
    title.append(ovIcon(cfg.ico, cfg.icoCls), el("span", "", cfg.l));
    l1.append(title);
    if (cfg.rightEl) l1.append(cfg.rightEl);
    else if (cfg.tag) l1.append(el("span", "ov-pill ov-" + cfg.tag[1], cfg.tag[0]));

    const l2 = el("div", "ov-l2");
    l2.append(el("b", cfg.valCls || "", cfg.v));
    if (cfg.v2) l2.append(el("em", "", cfg.v2));

    card.append(l1, l2);
    if (cfg.meter !== undefined) {
      if (cfg.meter !== null) {
        const row = el("div", "ov-meter-row");
        const m = el("div", "meter"), fi = el("i");
        fi.style.width = Math.max(0, Math.min(100, cfg.meter)).toFixed(1) + "%";
        m.append(fi);
        row.append(m, el("span", "ov-meter-txt", cfg.meterText || ""));
        card.append(row);
      } else {
        card.append(el("small", "ov-l3", cfg.s || ""));
      }
    } else if (Array.isArray(cfg.subParts)) {
      const s = el("small", "ov-l3 parts");
      s.append(...usageParts(cfg.subParts));
      card.append(s);
    } else {
      card.append(el("small", "ov-l3", cfg.s || ""));
    }
    strip.append(card);
  };

  buildTile({ k: "cost", ico: OV_ICO_COST, icoCls: "ico-green", l: t("Spend"), v: costVal, valCls: costVal !== "—" ? "green" : "", v2: costVal2, tag: costTag, s: costSub, title: costTitle });
  buildTile({ k: "tokens", ico: OV_ICO_TOK, icoCls: "ico-blue", l: t("Tokens"), v: fmtN(tokTotal), v2: u.reasoning ? t("{n} reasoning", { n: fmtN(u.reasoning) }) : "", rightEl: usageTokensPick(), subParts: tokSubParts, title: tokTitle });
  buildTile({ k: "cache", ico: OV_ICO_CACHE, icoCls: "ico-cyan", l: t("Cache hit rate"), v: hitPct, v2: cacheVal2, tag: cacheTag, meter: cacheHasTraffic ? 100 * (hitRate || 0) : null, meterText: t("{w} write", { w: fmtN(u.cache_write) }), s: t("No prompt cache traffic yet"), title: cacheTitle });
  buildTile({ k: "speed", ico: OV_ICO_SPEED, icoCls: "ico-amber", l: t("Speed & TTFT"), v: speedVal, v2: speedVal2, tag: speedTag, s: speedSub });
}

// Merge rows sharing the same model across multiple accounts/providers so the
// Models tab shows one intuitive line per model (per-account split lives in Accounts).
function aggregateUsageModels(models) {
  const byModel = new Map();
  for (const g of models || []) {
    const key = g.model || g.name || g.id;
    let agg = byModel.get(key);
    if (!agg) {
      agg = {
        id: key,
        name: g.name || g.model || g.id,
        model: g.model || "",
        provider: g.provider || "",
        icon: g.icon || "generic",
        calls: 0, errors: 0, retried: 0, loops: 0,
        input: 0, output: 0, cache_read: 0, cache_write: 0, cache_unknown: 0, reasoning: 0,
        cost: 0, unpriced: 0, cache_saved: 0,
        timed: 0, ttft_ms: 0, ttft_p50_ms: 0, ttft_p95_ms: 0,
        decode_n: 0, decode_ms: 0, decode_out: 0,
        floor_n: 0, floor_ms: 0, floor_out: 0,
        own: { calls: 0 },
        billings: new Set(),
        providers: new Set(),
        rawItems: [],
      };
      byModel.set(key, agg);
    }
    agg.calls += g.calls || 0;
    agg.errors += g.errors || 0;
    agg.retried += g.retried || 0;
    agg.loops += g.loops || 0;
    agg.input += g.input || 0;
    agg.output += g.output || 0;
    agg.cache_read += g.cache_read || 0;
    agg.cache_write += g.cache_write || 0;
    agg.cache_unknown += g.cache_unknown || 0;
    agg.reasoning += g.reasoning || 0;
    agg.cost += g.cost || 0;
    agg.unpriced += g.unpriced || 0;
    agg.cache_saved += g.cache_saved || 0;
    agg.timed += g.timed || 0;
    agg.ttft_ms += g.ttft_ms || 0;
    if ((g.ttft_p95_ms || 0) > agg.ttft_p95_ms) agg.ttft_p95_ms = g.ttft_p95_ms || 0;
    agg.decode_n += g.decode_n || 0;
    agg.decode_ms += g.decode_ms || 0;
    agg.decode_out += g.decode_out || 0;
    agg.floor_n += g.floor_n || 0;
    agg.floor_ms += g.floor_ms || 0;
    agg.floor_out += g.floor_out || 0;
    agg.own.calls += g.own?.calls || 0;
    if (g.billing) agg.billings.add(g.billing);
    const prov = (g.sub || "").split(" · ")[0].trim();
    if (prov) agg.providers.add(prov);
    agg.rawItems.push(g);
  }
  const out = [];
  for (const agg of byModel.values()) {
    if (agg.rawItems.length === 1) {
      agg.ttft_p50_ms = agg.rawItems[0].ttft_p50_ms || 0;
      agg.ttft_p95_ms = agg.rawItems[0].ttft_p95_ms || 0;
    } else {
      agg.ttft_p50_ms = agg.timed > 0 ? Math.round(agg.ttft_ms / agg.timed) : 0;
    }
    const provs = [...agg.providers];
    const n = agg.rawItems.length;
    const onlyDirect = agg.billings.size === 1 && agg.billings.has("direct");
    const onlySub = agg.billings.size === 1 && agg.billings.has("sub");
    if (onlyDirect) {
      agg.badge = [t("Direct") + " · " + t("Local session"), "acc"];
      agg.barCls = "";
    } else if (onlySub) {
      const pLabel = provs.length === 1 ? provs[0] : "";
      const acctSuffix = n > 1 ? ` (${t("{n} accounts", { n })})` : "";
      agg.badge = [t("Sub") + (pLabel ? " · " + pLabel : "") + acctSuffix, "ok"];
      agg.barCls = "ok";
    } else if (agg.billings.size > 1) {
      agg.badge = [provs.slice(0, 2).join(" / ") || t("All"), "muted"];
      agg.barCls = "";
    } else {
      const pLabel = provs.length === 1 ? provs[0] : "";
      agg.badge = [t("API") + (pLabel ? " · " + pLabel : ""), "warn"];
      agg.barCls = "warn";
    }
    out.push(agg);
  }
  return out;
}

function renderUsageAnalytics(u) {
  const host = $("#usageAnalytics");
  if (!host) return;
  if (!u || !u.calls) {
    host.hidden = true;
    return;
  }
  host.hidden = false;
  const fmtMoney = (v) => fmtCost({ cost: v }) || (currency === "cny" && fx.rate > 0 ? "¥0" : "$0");

  // 1. Metric switcher
  const mSeg = $("#uaMetric");
  mSeg.setAttribute("role", "group");
  mSeg.replaceChildren();
  for (const [id, label] of [["cost", "Spend"], ["tokens", "Tokens"], ["cache", "Cache"], ["speed", "Speed"]]) {
    const b = el("button", "opt" + (usageMetric === id ? " on" : ""), t(label));
    b.type = "button";
    b.setAttribute("aria-pressed", String(usageMetric === id));
    b.onclick = () => {
      if (usageMetric !== id) setUsageMetric(id);
      else if (usageAnalyticsFolded) setUsageAnalyticsFolded(false);
    };
    mSeg.append(b);
  }
  slide(mSeg, "uaMetric");

  // 2. Dimension tabs (Models / Agents / Accounts / Gateway keys)
  const aggModels = aggregateUsageModels(u.models);
  const hid = new Set(state.settings?.usageAgentsHidden || []);
  const visAgents = (u.agents || []).filter((g) => !hid.has(g.id));
  const hidAgents = (u.agents || []).filter((g) => hid.has(g.id));
  const accounts = u.accounts || [];
  const keys = u.callerKeys || [];
  const dims = [
    { id: "models", label: "Models", rows: aggModels, show: true },
    { id: "agents", label: "Agents", rows: visAgents, show: true },
    { id: "accounts", label: "Accounts", rows: accounts, show: accounts.length > 0 },
    { id: "keys", label: "Gateway keys", rows: keys, show: keys.length > 0 },
  ].filter((d) => d.show);
  if (!dims.some((d) => d.id === usageDim)) usageDim = dims[0]?.id || "models";

  const dSeg = $("#uaDim");
  dSeg.setAttribute("role", "group");
  dSeg.replaceChildren();
  for (const d of dims) {
    const b = el("button", "opt" + (usageDim === d.id ? " on" : ""));
    b.type = "button";
    b.setAttribute("aria-pressed", String(usageDim === d.id));
    b.append(el("span", "", t(d.label)), el("span", "ua-cnt", String(d.rows.length)));
    b.onclick = () => {
      if (usageDim !== d.id) setUsageDim(d.id);
      else if (usageAnalyticsFolded) setUsageAnalyticsFolded(false);
    };
    dSeg.append(b);
  }
  slide(dSeg, "uaDim");
  applyUsageAnalyticsFold();

  // 3. Metric-aware timeline bar chart (#chart)
  const chart = $("#chart");
  chart.hidden = false;
  chart.replaceChildren();
  const series = u.series || [];
  const bkt = u.bucket === "hour" ? "Hourly" : u.bucket === "week" ? "Weekly" : "Daily";
  const descKey = {
    cost: bkt + " spend",
    tokens: bkt + " tokens",
    cache: bkt + " cache hit rate",
    speed: bkt + " output speed",
  }[usageMetric];
  const pointVal = (p) => {
    if (usageMetric === "cost") return p.cost || 0;
    if (usageMetric === "cache") { const r = cacheHitOf(p); return r !== null ? 100 * r : 0; }
    if (usageMetric === "speed") return ovSpeedOf(p) || ledSpeed(p) || 0;
    return usageTokens(p);
  };
  const vals = series.map(pointVal);
  const rawPeak = Math.max(0, ...vals);
  const peak = usageMetric === "cache" ? 100 : Math.max(usageMetric === "cost" ? 1e-6 : 1, rawPeak);
  const peakStr = usageMetric === "cost" ? (rawPeak > 0 ? fmtMoney(rawPeak) : "—")
    : usageMetric === "cache" ? (rawPeak > 0 ? Math.round(rawPeak) + "%" : "—")
    : usageMetric === "speed" ? (rawPeak > 0 ? Math.round(rawPeak) + " t/s" : "—")
    : fmtN(rawPeak);

  const meta = el("div", "ua-chart-meta");
  const descText = t(descKey) + (usageMetric === "tokens" ? " · " + t(usageWithCache ? "With cache" : "Without cache") : "");
  meta.append(el("span", "", descText), el("span", "peak", t("Peak {v}", { v: peakStr })));

  const bars = el("div", "bars");
  const labels = el("div", "labels");
  const n = series.length;
  const every = n <= 8 ? 1 : n <= 31 ? Math.ceil(n / 6) : Math.ceil(n / 5);
  const dayOf = (p) => u.bucket === "hour" || !p.time ? p.label : new Date(p.time).toLocaleDateString(intlLang(), { month: "short", day: "numeric" });
  series.forEach((p, i) => {
    const b = el("div", "bar");
    const v = vals[i];
    if (usageMetric === "tokens") {
      const inp = el("i", "in"), out = el("i", "out");
      inp.style.height = (100 * Math.max(0, usageTokens(p) - (p.output || 0)) / peak).toFixed(1) + "%";
      out.style.height = (100 * (p.output || 0) / peak).toFixed(1) + "%";
      b.append(out, inp);
    } else {
      const bar = el("i", usageMetric);
      bar.style.height = (v > 0 ? Math.max(2, 100 * v / peak) : 0).toFixed(1) + "%";
      b.append(bar);
    }
    const when = u.bucket === "hour" ? `${p.label}:00` : u.bucket === "week" ? t("week of {label}", { label: dayOf(p) }) : dayOf(p);
    if (p.calls) {
      const extras = [];
      if (fmtCost(p)) extras.push("≈" + fmtCost(p));
      const hr = cacheHitOf(p);
      if (hr !== null) extras.push(t("Hit {p}", { p: Math.round(100 * hr) + "%" }));
      const sp = ovSpeedOf(p) || ledSpeed(p);
      if (sp > 0) extras.push(Math.round(sp) + " t/s");
      b.title = t(p.calls === 1 ? "{when} · {tokens} tokens · {n} call" : "{when} · {tokens} tokens · {n} calls", { when, tokens: fmtN(usageTokens(p)), n: p.calls }) + (extras.length ? " · " + extras.join(" · ") : "");
    } else {
      b.title = t("{when} · nothing", { when });
    }
    bars.append(b);
    const last = i === n - 1 && (n - 1) % every >= every / 2;
    labels.append(el("span", "", i % every === 0 || last ? dayOf(p) : ""));
  });
  chart.append(meta, bars, labels);
  fitChartLabels();

  // 4. Metric-aware ranked rows (#uaList)
  const listBox = $("#uaList");
  keepIcons(listBox);
  listBox.replaceChildren();
  const activeDim = dims.find((d) => d.id === usageDim) || dims[0];
  const rawRows = [...(activeDim?.rows || [])];

  const speedOf = (g) => ovSpeedOf(g) || ledSpeed(g) || 0;
  if (usageMetric === "cost") {
    rawRows.sort((a, b) => (b.cost || 0) - (a.cost || 0) || usageTokens(b) - usageTokens(a));
  } else if (usageMetric === "tokens") {
    rawRows.sort((a, b) => usageTokens(b) - usageTokens(a));
  } else if (usageMetric === "cache") {
    rawRows.sort((a, b) => {
      const ha = cacheHitOf(a), hb = cacheHitOf(b);
      if (ha === null && hb === null) return usageTokens(b) - usageTokens(a);
      if (ha === null) return 1;
      if (hb === null) return -1;
      return hb - ha || (b.cache_read || 0) - (a.cache_read || 0);
    });
  } else {
    rawRows.sort((a, b) => speedOf(b) - speedOf(a) || (b.calls || 0) - (a.calls || 0));
  }

  const totalCost = Math.max(1e-6, rawRows.reduce((s, g) => s + (g.cost || 0), 0));
  const totalTok = Math.max(1, rawRows.reduce((s, g) => s + usageTokens(g), 0));
  const maxSpeed = Math.max(1, ...rawRows.map(speedOf));

  const buildRow = (g, act) => {
    const r = el("div", "ua-row");
    r.dataset.id = g.id || "";

    // Col 1: icon + name + clean badge + concise subline
    const who = el("div", "ua-who");
    const head = el("div", "ua-head-row");
    head.append(icon(g.icon || "generic"));
    const nmWrap = el("div", "ua-nm-wrap");
    const nm = el("div", "ua-name");
    // a gateway key's name is the user's own label (own-name), not an
    // account Hide accounts hides
    nm.append(el("span", g.name ? (usageDim === "keys" ? "own-name" : "") : "faint", g.name || t("account not recorded")));
    if (usageDim === "agents" && g.id === "magpie") nm.append(ownBadge());
    if (usageDim === "models" && g.badge) {
      nm.append(el("span", "ov-pill ov-" + g.badge[1], g.badge[0]));
    } else if (g.sub && usageDim !== "models") {
      nm.append(el("span", "ov-pill ov-muted", g.sub));
    }
    const subParts = [];
    if (usageDim === "agents") {
      const counted = Object.entries(state.settings?.clientAgents || {}).filter(([, as]) => as === g.id).map(([c]) => c);
      if (counted.length) subParts.push(t("with {clients}", { clients: counted.join(", ") }));
    }
    subParts.push(t(g.calls === 1 ? "{n} call" : "{n} calls", { n: fmtN(g.calls) }));
    if (usageDim !== "agents" && g.own?.calls) subParts.push(ownCalls(g.own.calls));
    if (g.errors) subParts.push(t("{n} failed", { n: fmtN(g.errors) }));
    if (g.loops) subParts.push(t("{n} looped", { n: fmtN(g.loops) }));
    if (g.retried) subParts.push(t("{n} answered on a retry", { n: fmtN(g.retried) }));
    const hr = cacheHitOf(g);
    if (hr !== null && usageMetric !== "cache") subParts.push(t("Hit {p}", { p: Math.round(100 * hr) + "%" }));
    const sp = speedOf(g);
    if (sp > 0 && usageMetric !== "speed") subParts.push(Math.round(sp) + " t/s");
    const subEl = el("div", "ua-sub", subParts.join(" · "));
    if (g.own?.calls) subEl.title = ownWhy();
    nmWrap.append(nm, subEl);
    head.append(nmWrap);
    who.append(head);

    // Col 2: metric bar + share label
    const barCol = el("div", "ua-bar-col");
    const bar = el("div", "ua-bar");
    let shareLbl = "", statMain = "—", statCls = "", statSub = "", tailNode = el("div", "ua-tail");
    if (usageMetric === "cost") {
      const pct = g.cost > 0 ? 100 * g.cost / totalCost : 0;
      const fi = el("i", g.barCls ?? (g.billing === "direct" ? "" : g.billing === "api" ? "warn" : "ok"));
      fi.style.width = (pct > 0 ? Math.max(2, pct) : 0).toFixed(1) + "%";
      bar.append(fi);
      shareLbl = g.cost > 0 ? t("{p} of spend", { p: (pct >= 10 ? pct.toFixed(0) : pct.toFixed(1)) + "%" }) : "";
      statMain = fmtCost(g) || "—";
      statCls = g.cost > 0 ? "green" : "";
      statSub = t(g.calls === 1 ? "{n} call" : "{n} calls", { n: fmtN(g.calls) });
      tailNode.append(el("b", "", fmtN(usageTokens(g))));
    } else if (usageMetric === "tokens") {
      const tok = usageTokens(g);
      const pct = 100 * tok / totalTok;
      const fi = el("i", "");
      fi.style.width = (tok > 0 ? Math.max(2, pct) : 0).toFixed(1) + "%";
      bar.append(fi);
      shareLbl = t("{p} of tokens", { p: (pct >= 10 ? pct.toFixed(0) : pct.toFixed(1)) + "%" });
      statMain = fmtN(tok);
      statSub = t("{a} in · {b} out", { a: fmtN(g.input), b: fmtN(g.output) }) + (g.reasoning ? " · " + t("{n} reasoning", { n: fmtN(g.reasoning) }) : "");
      tailNode.append(el("span", "green", fmtCost(g) ? "≈" + fmtCost(g) : ""));
    } else if (usageMetric === "cache") {
      const prompt = Math.max(1, (g.input || 0) + (g.cache_read || 0) + (g.cache_write || 0) - (g.cache_unknown || 0));
      const rPct = hr !== null ? 100 * (g.cache_read || 0) / prompt : 0;
      const wPct = hr !== null ? 100 * (g.cache_write || 0) / prompt : 0;
      const mPct = hr !== null ? Math.max(0, 100 - rPct - wPct) : 0;
      if (hr !== null) {
        const iR = el("i", "sky"); iR.style.width = rPct.toFixed(1) + "%";
        const iW = el("i", ""); iW.style.width = wPct.toFixed(1) + "%";
        const iM = el("i", "warn muted-bar"); iM.style.width = mPct.toFixed(1) + "%";
        bar.append(iR, iW, iM);
        bar.title = t("Read {r}% · Write {w}% · Uncached {m}%", { r: Math.round(rPct), w: Math.round(wPct), m: Math.round(mPct) });
        shareLbl = t("Read {r} · Uncached {m}%", { r: fmtN(g.cache_read), m: Math.round(mPct) });
      }
      statMain = hr !== null ? (hr * 100).toFixed(1) + "%" : "—";
      statSub = g.cache_read || g.cache_write ? t("{r} read · {w} write", { r: fmtN(g.cache_read), w: fmtN(g.cache_write) }) : t("No prompt cache traffic yet");
      if (g.cache_saved > 0) tailNode.append(el("span", "green", t("Saved {v}", { v: fmtMoney(g.cache_saved) })));
    } else {
      const gt = ovTtftOf(g), gp95 = g.ttft_p95_ms || 0;
      const fi = el("i", "warn");
      fi.style.width = (sp > 0 ? Math.max(4, 100 * sp / maxSpeed) : 0).toFixed(1) + "%";
      bar.append(fi);
      shareLbl = [gt ? t("TTFT {ms}", { ms: ledTook(gt) }) : "", gp95 ? "P95 " + ledTook(gp95) : ""].filter(Boolean).join(" · ");
      statMain = sp > 0 ? Math.round(sp) + " t/s" : (gt ? ledTook(gt) : "—");
      statSub = gt ? t("TTFT {ms}", { ms: ledTook(gt) }) : t("No timed streamed replies yet");
      tailNode.append(el("span", "", t(g.calls === 1 ? "{n} call" : "{n} calls", { n: fmtN(g.calls) })));
    }
    barCol.append(bar);
    if (shareLbl) barCol.append(el("span", "ua-share-lbl", shareLbl));

    // Col 3: primary stat + sub
    const stat = el("div", "ua-stat");
    stat.append(el("b", statCls, statMain));
    if (statSub) stat.append(el("small", "", statSub));

    r.append(who, barCol, stat, tailNode);
    if (act) act(r, g, tailNode);
    return r;
  };

  if (!rawRows.length) {
    listBox.append(el("div", "ua-empty", t("No data for this view yet.")));
  } else {
    for (const g of rawRows) {
      if (usageDim === "agents") {
        listBox.append(buildRow(g, (r, item, tailNode) => {
          r.classList.add("acts");
          const b = el("button", "icon us-more");
          b.type = "button";
          b.setAttribute("aria-haspopup", "menu");
          b.setAttribute("aria-label", t("Actions for {name}", { name: item.name || item.id }));
          b.append(svg(DOTS, 14, 2.2));
          const counted = Object.entries(state.settings?.clientAgents || {}).filter(([, as]) => as === item.id).map(([c]) => c);
          const menu = () => {
            const again = agentMenu?.anchor === b;
            closeAgentMenu();
            if (again) return;
            openRowMenu(b, [
              ...(countable(item.id) ? [{ name: "Count as an agent…", icon: COUNT_AS, run: () => pickCountAs(b, item) }] : []),
              ...counted.map((c) => ({ name: t("Count {client} on its own", { client: c }), icon: OUT, run: () => countClientAs(c, "") })),
              { name: "Hide from this list", icon: EYE_OFF, sep: countable(item.id) || counted.length > 0, run: () => hideUsageAgent(item.id, true) },
            ]);
          };
          b.onclick = (e) => { e.stopPropagation(); menu(); };
          r.oncontextmenu = (e) => { e.preventDefault(); menu(); };
          tailNode.append(b);
        }));
      } else if (usageDim === "models") {
        const clearTargets = [];
        const seenPM = new Set();
        for (const raw of g.rawItems || []) {
          // a router's row (auto → the model it picked) clears the router's
          // calls, which were made under it
          const target = raw.asked ? { ...raw, model: raw.asked, name: raw.asked } : raw;
          if (!target.model) continue;
          const k = (target.provider || "") + "|" + target.model;
          if (seenPM.has(k)) continue;
          seenPM.add(k);
          clearTargets.push(target);
        }
        listBox.append(buildRow(g, clearTargets.length ? (r, item, tailNode) => {
          r.classList.add("acts");
          const b = el("button", "icon us-more");
          b.type = "button";
          b.setAttribute("aria-haspopup", "menu");
          b.setAttribute("aria-label", t("Actions for {name}", { name: item.name || item.model }));
          b.append(svg(DOTS, 14, 2.2));
          const menu = () => {
            const again = agentMenu?.anchor === b;
            closeAgentMenu();
            if (again) return;
            const items = clearTargets.length === 1
              ? [{ name: "Clear usage…", icon: USAGE_CLEAR, run: () => clearUsage(clearTargets[0]) }]
              : clearTargets.map((raw) => ({
                  name: t("Clear usage…") + ((raw.sub || raw.provider) ? " (" + (raw.sub || raw.provider).split(" · ")[0] + ")" : ""),
                  literalName: true,
                  icon: USAGE_CLEAR,
                  run: () => clearUsage(raw),
                }));
            openRowMenu(b, items);
          };
          b.onclick = (e) => { e.stopPropagation(); menu(); };
          r.oncontextmenu = (e) => { e.preventDefault(); menu(); };
          tailNode.append(b);
        } : null));
      } else {
        listBox.append(buildRow(g, null));
      }
    }
  }
  keptIcons = null;

  // Hidden agents line (shown under the Agents tab when any agent is hidden)
  const hb = $("#usageAgentsHid");
  const showHid = usageDim === "agents" && hidAgents.length > 0;
  hb.hidden = !showHid;
  if (!hidAgents.length) usageHidOpen = false;
  if (showHid) {
    const line = hb.querySelector(".us-hidline"), hl = hb.querySelector(".list");
    line.replaceChildren(el("span", "", t("{n} hidden", { n: hidAgents.length })), svg(CHEV, 11, 1.6));
    line.title = t("Hidden from this list only: their calls still count in the totals and the chart. Click to see them.");
    line.setAttribute("aria-expanded", String(usageHidOpen));
    line.onclick = () => { usageHidOpen = !usageHidOpen; renderUsageAnalytics(u); };
    hl.hidden = !usageHidOpen;
    hl.replaceChildren();
    if (usageHidOpen) {
      for (const g of hidAgents) {
        const row = buildRow(g, (r, item, tailNode) => {
          r.classList.add("hid", "acts");
          const ub = el("button", "text us-unhide", t("Unhide"));
          ub.type = "button";
          ub.onclick = (e) => { e.stopPropagation(); hideUsageAgent(item.id, false); };
          tailNode.append(ub);
        });
        hl.append(row);
      }
    }
  }
}

function renderUsage() {
  const u = usage;
  const view = $("#view-usage");
  view.classList.remove("loading");
  view.removeAttribute("aria-busy");
  renderPeriod();
  renderUsageSource();
  const scope = $("#usageScope");
  if (scope) {
    scope.textContent = t(
      usageSource === "all" ? "Includes gateway and deduplicated local direct sessions. Local rejections are excluded from totals."
        : usageSource === "direct" ? "Local direct session calls only (not routed through the gateway)."
        : "Gateway calls only; session-log calls are in Requests. Local rejections are excluded from totals.",
    );
  }
  // On Overview, the unified 4-card top dashboard shows spend & KPIs cleanly;
  // keep #usageCost empty and hide the legacy #stats strip once calls exist.
  costHead("", "", "");
  renderUsageOverview();

  const stats = $("#stats");
  stats.replaceChildren();
  const empty = !u.calls;
  if (empty) {
    const ua = $("#usageAnalytics");
    if (ua) ua.hidden = true;
    $("#usageAgentsHid").hidden = true;
    stats.hidden = false;
    stats.classList.add("empty");
    stats.append(el("div", "none", t(noCallsIn(period)) + " " + t("Point an agent at a catalog model and use it; every call through the gateway is counted here.")));
    $("#usageNote").textContent = "";
    $("#usageClear").hidden = true;
    return;
  }
  stats.hidden = true;
  stats.classList.remove("empty");

  renderUsageAnalytics(u);
  $("#usageNote").textContent = t("Counted from the providers' own usage reports on every call through the gateway · {path}", { path: u.path });
  const clear = $("#usageClear");
  clear.hidden = false;
  clear.onclick = () => clearUsage();
  // the account cards say how many of this period's requests were
  // magpie's own (ownLine), which they could only once the summary came
  if (quotas && (u.accounts?.some((g) => g.own?.calls) || $("#subscriptionUsage .quota-own"))) renderQuotas();
}

// clearUsage clears the Usage page's figures, after the reader confirms:
// one model's (g, from the Models list) or everything's (no g). The calls
// up to now stop being counted on the usage pages, here and on the
// computers this one syncs with; the request log keeps them, so a key's
// spending limit and the allowances still count them
// (settings.UsageCleared).
const USAGE_CLEAR = "M3 4.5h10M6.5 4.5V3h3v1.5M4.5 4.5l.6 8.5h5.8l.6-8.5M7 7v3.5M9 7v3.5";
async function clearUsage(g) {
  const ok = await confirmAction(
    g ? t("Clear the usage of {model}?", { model: g.name || g.model }) : t("Clear all usage?"),
    (g
      ? t("Every call to {model} at {provider} so far stops being counted on the Usage page: its requests, tokens, cost, speed and cache, in every period, on this computer and those it syncs with.", { model: g.name || g.model, provider: (g.sub || g.provider || "").split(" · ")[0] })
      : t("Every call so far stops being counted on the Usage page: the requests, tokens, cost, speed and cache of every agent and model, in every period, on this computer and those it syncs with."))
      + " " + t("Gateway keys' spending limits and the allowances still count these calls. This can't be undone."),
    t("Clear"),
  );
  if (!ok) return;
  try {
    await api("usage/clear", g ? { provider: g.provider || "", model: g.model } : {});
    status(g ? t("The usage of {model} is cleared", { model: g.name || g.model }) : t("All usage is cleared"), "ok");
    ledger = null;
    await loadUsage();
  } catch (e) {
    status(e.message, "err");
  }
}

// countable is whether the Usage page's Agents list offers to count a
// client as an agent: one magpie doesn't know, not magpie's own (#1839)
// nor the calls that named no client.
const COUNT_AS = "M3 3v3.5A3.5 3.5 0 0 0 6.5 10H13M10 7l3 3-3 3";
function countable(id) {
  return !!id && id !== "other" && !/^magpie/i.test(id) && !(state.clients || []).some((a) => a.id === id);
}
// pickCountAs opens the agents a client can be counted as, under its menu
// button.
function pickCountAs(anchor, g) {
  const opts = (state.clients || []).filter((a) => a.id !== "magpie").map((a) => ({ v: a.id, name: a.name, literalName: true, note: "" }));
  openProtoMenu(anchor, opts, "", (v) => countClientAs(g.id, v), "Count this client's calls as", "", "left", false, opts.length > 8 ? "Search agents…" : "");
}
// countClientAs counts a client's calls as an agent's on the Usage and
// Sessions pages, or on its own again (as ""), and draws the page again
// from the ledger read anew: the history is counted the new way too.
async function countClientAs(client, as) {
  try {
    const s = await api("usage/arrange", { count: { client, as } });
    state.settings = { ...state.settings, clientAgents: s.clientAgents || {} };
    status(as ? t("{client} is counted as {agent}", { client, agent: (state.clients || []).find((a) => a.id === as)?.name || as }) : t("{client} is counted on its own", { client }), "ok");
    await loadUsage();
  } catch (e) {
    status(e.message, "err");
  }
}

// hideUsageAgent takes a client out of the Usage page's Agents list, or
// puts it back: drawn at once, put back if the save fails. Its calls stay
// in the ledger and in every total.
async function hideUsageAgent(id, hide) {
  const prev = state.settings || {};
  const cur = (prev.usageAgentsHidden || []).filter((k) => k !== id);
  const agentsHidden = hide ? [...cur, id] : cur;
  state.settings = { ...prev, usageAgentsHidden: agentsHidden };
  const again = () => {
    if (!usage) return;
    renderUsage();
    // the focus stays on the list: the row put back, else the hidden line
    const to = hide ? $("#usageAgentsHid .us-hidline") : $(`#uaList .ua-row[data-id="${CSS.escape(id)}"] .us-more`);
    (to && !to.closest("[hidden]") ? to : null)?.focus({ preventScroll: true });
  };
  again();
  try {
    const s = await api("usage/arrange", { agentsHidden });
    state.settings = { ...state.settings, usageAgentsHidden: s.usageAgentsHidden || [] };
  } catch (e) {
    state.settings = prev;
    again();
    status(e.message, "err");
  }
}

// ---------- allowance cards hidden from the Overview ----------
//
// An allowance card can be hidden from the Overview (whqtian_07012 on
// Discord: StepFun's plan card wanted, its balance card not), from the
// card's own menu (quotaCardMenus). Only from this page: routing, caps and
// the counting never hear of it, the tray panel's Allowances tab has its
// own (Arrange), and a menu bar cell asking for a hidden card shows it
// until the page is left. Each is kept by its tray card id and its kind
// (cardHideKey), in magpie's settings (usageCardsHidden), so every window
// and magpie web agree; one line at the section's end says how many, and
// has them back.
let quotaHidOpen = false; // the hidden cards listed under their line
let usagePeek = ""; // a card a menu bar cell asked for, shown though hidden
new MutationObserver(() => { if ($("#view-usage").hidden) usagePeek = ""; }).observe($("#view-usage"), { attributes: true, attributeFilter: ["hidden"] });
const cardHideKind = (q) => q.balance && !q.windows?.length && !q.plan ? "balance" : "plan";
const cardHideKey = (q) => trayCardID(q) + "|" + cardHideKind(q);
// the keys a card as drawn stands for: a plan's card carrying its key's
// balance (keyCards) hides both
const cardHideKeys = (q) => [cardHideKey(q), ...(q.balanceCard ? [q.balanceCard + "|balance"] : [])];
const hiddenCards = () => new Set(state.settings?.usageCardsHidden || []);
const cardPeeked = (q) => !!usagePeek && (trayCardID(q) === usagePeek || q.provider === usagePeek);
// overviewCards: the cards the Overview draws, a provider's keys sharing
// one balance already one card (sharedBalances), the hidden left out
function overviewCards(list) {
  const hid = hiddenCards();
  list = sharedBalances(list);
  return hid.size ? list.filter((q) => !hid.has(cardHideKey(q)) || cardPeeked(q)) : list;
}
// quotaCardMenus gives a card its menu: a right-click, the keyboard's menu
// key on its handle, or on a touch screen a long press (iOS Safari sends
// no contextmenu for one), for the account whose section it was on, or
// the whole card from its head
let quotaPressed = 0; // when a long press last opened a card's menu
// the mouse events a phone makes up once the finger lifts don't close it,
// nor press what the finger was on
const quotaPressing = () => !!agentMenu && performance.now() - quotaPressed < 1000;
for (const k of ["mousedown", "click"]) addEventListener(k, (e) => { if (quotaPressing() && !e.target.closest?.(".row-menu")) { e.stopImmediatePropagation(); e.preventDefault(); } }, true);
function quotaCardMenus(card, subs) {
  let press = null;
  card.oncontextmenu = (e) => {
    if (e.target.closest("input, textarea")) return;
    e.preventDefault();
    // Android sends one after the long press that opened it already
    if (quotaPressing()) return;
    quotaCardMenu(e.target, card, subs);
  };
  const stop = () => { clearTimeout(press?.timer); press = null; };
  card.addEventListener("pointerdown", (e) => {
    stop();
    if (e.pointerType !== "touch" || usageArranging || e.target.closest(".us-handle, input, textarea")) return;
    const at = e.target;
    press = { x: e.clientX, y: e.clientY, timer: setTimeout(() => { press = null; quotaPressed = performance.now(); quotaCardMenu(at, card, subs); }, 550) };
  });
  card.addEventListener("pointermove", (e) => { if (press && Math.hypot(e.clientX - press.x, e.clientY - press.y) > 8) stop(); });
  for (const k of ["pointerup", "pointercancel", "pointerleave"]) card.addEventListener(k, stop);
}
function quotaCardMenu(target, card, subs) {
  let part = [...card.children].find((c) => c.contains(target));
  while (part && !part.classList.contains("subscription-account") && !part.classList.contains("subscription-head")) part = part.previousElementSibling;
  const who = part?.classList.contains("subscription-account") && subs.find((q) => trayCardID(q) === part.dataset.card);
  const of = who ? [who] : subs;
  const anchor = card.querySelector(".us-handle") || card.querySelector(".subscription-head");
  const again = agentMenu?.anchor === anchor;
  closeAgentMenu();
  if (again) return;
  const one = of.length === 1 && of[0];
  openRowMenu(anchor, [
    { name: who && subs.length > 1 ? "Hide this account from Overview" : "Hide from Overview", icon: EYE_OFF, run: () => hideQuotaCards(of.flatMap(cardHideKeys), true) },
    // a plan's card showing its key's balance: the balance alone
    ...(one?.balanceCard ? [{ name: "Hide its balance from Overview", icon: EYE_OFF, run: () => hideQuotaCards([one.balanceCard + "|balance"], true) }] : []),
  ]);
}
// renderQuotaHid: the line under the cards saying how many are hidden,
// opening them, each with Unhide, and Show all
function renderQuotaHid() {
  const hb = $("#quotaHid");
  const hid = hiddenCards();
  const hidden = quotas && hid.size ? sharedBalances(quotas).filter((q) => hid.has(cardHideKey(q)) && !cardPeeked(q)) : [];
  hb.hidden = !hidden.length;
  if (!hidden.length) { quotaHidOpen = false; return; }
  const line = hb.querySelector(".us-hidline"), hl = hb.querySelector(".list");
  let all = hb.querySelector(".us-showall");
  if (!all) {
    all = el("button", "text us-showall", t("Show all"));
    all.type = "button";
    hb.append(all);
  }
  all.textContent = t("Show all");
  all.hidden = !quotaHidOpen || hidden.length < 2;
  all.onclick = () => hideQuotaCards(hidden.map(cardHideKey), false);
  line.replaceChildren(el("span", "", t("{n} hidden", { n: hidden.length })), svg(CHEV, 11, 1.6));
  line.title = t("Hidden from the Overview only: they are still used and counted. Click to see them.");
  line.setAttribute("aria-expanded", String(quotaHidOpen));
  line.onclick = () => { quotaHidOpen = !quotaHidOpen; renderQuotaHid(); };
  hl.hidden = !quotaHidOpen;
  hl.replaceChildren();
  if (!quotaHidOpen) return;
  for (const q of hidden) {
    const r = el("div", "row stat hid acts");
    r.dataset.id = cardHideKey(q);
    r.append(icon(q.icon));
    const who = el("div", "who");
    who.append(el("div", "name", quotaName(q)), el("div", "sub", [q.alias || q.user, t(cardHideKind(q) === "balance" ? "Balance" : "Plan")].filter(Boolean).join(" · ")));
    const b = el("button", "text us-unhide", t("Unhide"));
    b.type = "button";
    b.onclick = (e) => { e.stopPropagation(); hideQuotaCards([cardHideKey(q)], false); };
    r.append(who, b);
    hl.append(r);
  }
}
// hideQuotaCards hides cards from the Overview, or has them back: drawn at
// once, put back if the save fails
async function hideQuotaCards(keys, hide) {
  const prev = state.settings || {};
  const cur = (prev.usageCardsHidden || []).filter((k) => !keys.includes(k));
  const cardsHidden = hide ? [...cur, ...keys] : cur;
  usagePeek = "";
  state.settings = { ...prev, usageCardsHidden: cardsHidden };
  const again = () => {
    renderQuotas();
    // the keyboard stays near: on the hidden line, or the card put back
    const to = $("#quotaHid .us-hidline");
    (hide && to && !to.closest("[hidden]") ? to : null)?.focus({ preventScroll: true });
  };
  again();
  try {
    const s = await api("usage/arrange", { cardsHidden });
    state.settings = { ...state.settings, usageCardsHidden: s.usageCardsHidden || [] };
  } catch (e) {
    state.settings = prev;
    again();
    status(e.message, "err");
  }
}

// ---------- requests ----------
//
// The ledger: every request of the period, one row each, newest first —
// what the agent asked for, where it went, the model sent and the one the
// reply says answered, the tokens, what they cost at effective prices, how long
// it took and how it ended — to set beside a vendor's own bill. The
// server pages it (/api/usage/requests) and saves it whole as CSV.

let ledger = null; // the page shown: { rows, offset, total, agents, …totals }
let ledgerWant = ""; // the ledParams it was read with
let ledOffset = 0, ledPurpose = "", ledAgent = "", ledProvider = "", ledAccount = "", ledCallerKey = "", ledFailed = false, ledRetried = false, ledQuery = "", ledModel = "", ledRoute = 0, ledComputer = "", ledDay = "", ledVia = "";
// ledMis: only the requests whose reply named another model (usage.Row.Swapped);
// ledSession: one session's, "none" those of none; ledRequested: those that
// asked for one model ("none" those of none), named ledReqName
let ledMis = false, ledSession = "", ledRequested = "", ledReqName = "";
// the rows by agent, model or session, each group's sums those of the whole
// period (usage.RowGroup), kept per viewer as the metric is
let ledGroup = "agent";
try {
  const g = localStorage.getItem("magpie.ledGroup");
  if (["", "agent", "model", "session"].includes(g)) ledGroup = g;
} catch {}
// the one request a route lists is never grouped, nor rows a filter keeps to
// one agent, model asked for or session: they would make a single group. The
// grouping is kept and comes back once that filter is let go.
const ledPinned = (by) => by === "agent" ? ledAgent : by === "model" ? ledRequested : by === "session" ? ledSession : "";
const ledGrouping = () => ledRoute || ledPinned(ledGroup) ? "" : ledGroup;

const LED_PAGE = 100;
// Remember the chart metric; start each app load split by model.
let ledMetric = "tokens", ledSplit = "model";
try {
  const m = localStorage.getItem("magpie.ledMetric");
  if (["tokens", "cost", "calls", "speed", "ttft", "traffic"].includes(m)) ledMetric = m;
} catch {}
// Columns or lines (molvqingtai on Discord), kept per viewer as the metric
// is; anything but "line", or a read that fails, is columns.
let ledLine = false;
try { ledLine = localStorage.getItem("magpie.ledChart") === "line"; } catch {}

// The filters a click set for the reader rather than one they picked in a
// filter's menu: someone in the chart's ranking or a day of its columns
// ("a click lists only theirs"), or a way in from elsewhere (the tray
// panel's Open Usage, a route Routing sent here). They last while the
// Requests are looked at, and go when the reader leaves them, for another
// tab or page (TJHHHH on Discord: a click on Codex in the ranking had
// every later visit list only Codex's requests). A filter picked in its
// menu stays, as one picked in a Mac app's does.
const ledLent = new Set();
const LED_UNLEND = {
  agent: () => { ledAgent = ""; },
  provider: () => { ledProvider = ""; },
  model: () => { ledModel = ""; ledQuery = ""; $("#ledQ").value = ""; },
  callerKey: () => { ledCallerKey = ""; },
  day: () => { ledDay = ""; },
  purpose: () => { ledPurpose = ""; },
  computer: () => { ledComputer = ""; },
  via: () => { ledVia = ""; },
  session: () => { ledSession = ""; },
  requested: () => { ledRequested = ""; ledReqName = ""; },
};
// the reader picked this filter themselves: it stays
const ledOwn = (k) => ledLent.delete(k);

let ledRouteInfo = null, ledBeforeRoute = null;
window.openUsageRoute = (route) => {
  if (!ledBeforeRoute) ledBeforeRoute = { period, ledOffset, ledPurpose, ledAgent, ledProvider, ledAccount, ledCallerKey, ledFailed, ledRetried, ledQuery, ledModel, ledComputer, ledDay, ledVia, ledMis, ledSession, ledRequested, ledReqName, lent: [...ledLent] };
  ledRoute = route.id;
  ledRouteInfo = route;
  ledOffset = 0; ledPurpose = ""; ledAgent = ""; ledProvider = ""; ledAccount = ""; ledCallerKey = ""; ledFailed = false; ledRetried = false; ledQuery = ""; ledModel = ""; ledComputer = ""; ledVia = ""; ledMis = false; ledSession = ""; ledRequested = ""; ledReqName = "";
  ledDay = "";
  ledLent.clear();
  $("#ledQ").value = "";
  period = "all";
  usageTab = "requests";
  ledger = null;
  show("usage");
};
// the Gateway page's link: the newest requests, the first page of them
window.openUsageRequests = () => {
  usageTab = "requests";
  if (ledOffset) { ledOffset = 0; ledger = null; }
  show("usage");
};
// the one request a route from Routing listed gives way to the list as it
// was before it
function ledRouteOff() {
  ledRoute = 0; ledRouteInfo = null;
  if (ledBeforeRoute) {
    ({ period, ledOffset, ledPurpose = "", ledAgent, ledProvider, ledAccount = "", ledCallerKey, ledFailed, ledRetried = false, ledQuery, ledModel, ledComputer = "", ledDay = "", ledVia = "", ledMis = false, ledSession = "", ledRequested = "", ledReqName = "" } = ledBeforeRoute);
    ledLent.clear();
    for (const k of ledBeforeRoute.lent || []) ledLent.add(k);
  }
  ledBeforeRoute = null;
  $("#ledQ").value = ledQuery;
}
// ledLeave: the reader leaves the Requests; what a click lent them goes
// (the rows drawn for them aren't shown again on the way back)
function ledLeave() {
  const routed = !!ledRoute;
  if (routed) ledRouteOff();
  if (!ledLent.size && !routed) return;
  for (const k of ledLent) LED_UNLEND[k]();
  ledLent.clear();
  ledOffset = 0;
  ledger = null;
}

function ledParams(extra) {
  const q = new URLSearchParams({ period });
  if (usageZone()) q.set("tz", usageZone());
  if (ledDay) q.set("day", ledDay);
  if (ledAgent) q.set("agent", ledAgent);
  if (ledPurpose) q.set("purpose", ledPurpose);
  if (ledProvider) q.set("provider", ledProvider);
  if (ledAccount) q.set("account", ledAccount);
  if (ledComputer) q.set("computer", ledComputer);
  if (ledCallerKey) q.set("callerKey", ledCallerKey);
  if (ledVia) q.set("via", ledVia);
  if (ledRoute) q.set("route", ledRoute);
  if (ledFailed) q.set("failed", "1");
  if (ledRetried) q.set("retried", "1");
  if (ledMis) q.set("mismatch", "1");
  if (ledSession) q.set("session", ledSession);
  if (ledRequested) q.set("requested", ledRequested);
  if (ledModel) q.set("model", ledModel);
  else if (ledQuery.trim()) q.set("q", ledQuery.trim());
  if (extra) for (const k in extra) q.set(k, extra[k]);
  return q.toString();
}

// One read of the ledger at a time (Vantiboo1ean, ~750k requests): the page
// asked again while it is read (the refresh button, the timer) waits for
// that read, and another page or filter cancels it. Each pick and press
// used to send one more, and a long history's reads, all still running,
// took the browser's few connections to magpie, so the page never came.
// flight: { want, ctl, p }
const ledFlights = { page: null, heat: null };
function ledRead(kind, path, want) {
  const was = ledFlights[kind];
  if (was?.want === want) return was.p;
  was?.ctl.abort();
  const ctl = new AbortController();
  const f = { want, ctl, p: api(path + want, undefined, undefined, ctl.signal) };
  ledFlights[kind] = f;
  const done = () => { if (ledFlights[kind] === f) ledFlights[kind] = null; };
  f.p.then(done, done);
  return f.p;
}
const ledAborted = (e) => e?.name === "AbortError";

// grouped, the page is its sums and groups: each group's rows are read
// when it is opened (ledGroupRows)
const ledPageWant = () => ledGrouping() ? ledParams({ group: ledGrouping(), offset: 0, limit: 1 }) : ledParams({ offset: ledOffset, limit: LED_PAGE });

// quiet: a refresh while it's looked at, redrawn only on a change.
// "open": the page opened again on the rows it showed (#4064, xisdumpling):
// they stay as they are while read, are drawn again only on a change, and
// that redraw (a hundred rows, their chart and heatmap) waits for the
// sidebar to settle on the page, not stopping it halfway
async function loadLedger(quiet) {
  if (!ledger && !quiet) renderLedgerLoading();
  // a pick over rows shown: they stay, dimmed, till its answer comes, so
  // the pick is seen taken (#1990, overstarry: over a long history the
  // read takes seconds, and the table sat as it was, as if the pick
  // hadn't been)
  else if (!quiet) ledPending(true);
  loadLedHeat().catch(() => {});
  const want = ledPageWant();
  let l;
  try { l = await ledRead("page", "usage/requests?", want); } catch (e) {
    if (ledAborted(e)) return; // another page or filter was picked, and is read instead
    ledPending(false);
    throw e;
  }
  if (want !== ledPageWant()) return; // another page or filter was picked meanwhile
  ledPending(false);
  if (quiet && JSON.stringify(l) === JSON.stringify(ledger)) return;
  if (quiet === "open") {
    const was = ledger;
    await navSettled();
    if (ledger !== was || want !== ledParams({ offset: ledOffset, limit: LED_PAGE })) return; // read again or drawn meanwhile
  }
  ledger = l;
  ledgerWant = want;
  if (view === "usage" && usageTab === "requests") renderLedger(quiet);
}
// navSettled: the sidebar's move to a page opened (navTopStep's spring,
// navSubEnter's tabs coming in) has run its course, or 700ms have passed
function navSettled() {
  const until = performance.now() + 700;
  return new Promise((done) => {
    const look = () => performance.now() < until && (window.navTop?.raf || document.querySelector("#nav .nav-sub.moving")) ? requestAnimationFrame(look) : done();
    look();
  });
}

function ledPending(on) {
  const wrap = $("#ledWrap");
  wrap.classList.toggle("led-pending", on);
  $("#ledSum").classList.toggle("led-pending", on); // its figures are the old pick's too
  if (on) wrap.setAttribute("aria-busy", "true");
  else wrap.removeAttribute("aria-busy");
}

function renderLedgerLoading() {
  const view = $("#view-usage");
  view.classList.add("loading");
  view.setAttribute("aria-busy", "true");
  renderPeriod(true);
  $("#usageCost").replaceChildren();
  $("#ledSum").textContent = "";
  $("#ledSum").hidden = false;
  $("#ledPager").hidden = true;
  const wrap = $("#ledWrap");
  wrap.classList.remove("none");
  wrap.replaceChildren();
  $("#ledHScroll").hidden = true;
  for (let i = 0; i < 5; i++) {
    const r = el("div", "led-sk");
    r.append(el("span", "skeleton sk-line"));
    wrap.append(r);
  }
}

// a formatter a language and form: toLocaleString with options makes one a call
const ledTimeFmt = new Map();
function ledTime(when) {
  const d = new Date(when), other = d.toDateString() !== new Date().toDateString();
  const k = intlLang() + other;
  let f = ledTimeFmt.get(k);
  if (!f) {
    const opts = { hour: "2-digit", minute: "2-digit", second: "2-digit", hour12: false };
    if (other) Object.assign(opts, { month: "short", day: "numeric" });
    ledTimeFmt.set(k, f = new Intl.DateTimeFormat(intlLang(), opts));
  }
  return f.format(d);
}
// how the model the reply named stands to the one asked for, as the server
// judged it (usage.Row.ServedAs): "swapped", "routed", "picked", "renamed",
// "same", or "" with none named; told from its flags by a server without it
const ledServedAs = (r) => !r.served ? "" : r.served_as || (r.swapped ? "swapped" : r.routed ? "routed" : r.served === r.model ? "same" : "renamed");
// the field each protocol's reply names its model in
const LED_SERVED_FIELD = { Responses: ["response.model", "Responses"], Anthropic: ["message.model", "Anthropic"], Gemini: ["modelVersion", "Gemini"], Chat: ["model", "Chat Completions"] };

// a request's model: a pill of the model asked for (the one sent for a row
// that kept none), and under it the one the reply named when that differs:
// amber, as the Routing page's tag, for another model; plain for the same
// model under another name, or the member a group or auto picked. The pill
// sets the three names side by side in a card (ledPop), on hover or focus,
// pinned by a click.
function ledModelCell(r) {
  const box = el("div", "led-mc");
  const name = r.req || r.model || "";
  const pill = el("button", "led-mp");
  pill.type = "button";
  const fam = (name.includes("/") ? name.split("/")[0] : r.providerName || r.provider || name).trim();
  pill.dataset.letter = (fam[0] || "?").toUpperCase();
  pill.append(el("span", "led-mn", name || "—"));
  if (!r.req && r.source !== "probe") pill.title = t("Not kept for requests before this version");
  pill.setAttribute("aria-expanded", "false");
  pill.setAttribute("aria-label", t("Compare the models of this request") + ": " + (name || "—"));
  pill.onmouseenter = () => ledPopShow(pill, r, false);
  pill.onmouseleave = () => ledPopLeave();
  pill.onfocus = () => ledPopShow(pill, r, false);
  pill.onblur = () => ledPopLeave();
  pill.onclick = (e) => {
    e.stopPropagation();
    if (ledPopAt === pill && ledPopPinned) ledPopHide();
    else ledPopShow(pill, r, true);
  };
  box.append(pill);
  const as = ledServedAs(r);
  if (as === "swapped" || as === "renamed" || as === "picked" || as === "routed") {
    const line = el("div", "led-sv " + as);
    if (as === "swapped") {
      line.append(el("span", "k", "⚠ " + t("Served model:")));
      const k = el("span", "v swap", r.served);
      k.title = window.swapWhy ? window.swapWhy({ model: r.sent || r.model, served: r.served, upstream: r.upstream }, { pinUnknown: true }) : "";
      line.append(k);
    } else {
      line.append(el("span", "k", as === "routed" ? t("Group picked:") : t("Reply named:")), el("span", "v", r.served));
      if (as === "routed" && window.routedWhy) line.title = window.routedWhy({ model: r.model, served: r.served });
    }
    box.append(line);
  }
  return box;
}

// the card the pills share, kept on the page's body: the table's box
// scrolls sideways and would clip one inside it
let ledPopAt = null, ledPopPinned = false, ledPopLeft = 0, ledPopKey = "";
function ledPopEl() {
  let p = $("#ledPop");
  if (p) return p;
  p = el("div", "led-pop");
  p.id = "ledPop";
  p.setAttribute("role", "tooltip");
  p.hidden = true;
  p.onmouseenter = () => clearTimeout(ledPopLeft);
  p.onmouseleave = () => ledPopLeave();
  p.onclick = (e) => e.stopPropagation();
  document.body.append(p);
  document.addEventListener("click", () => { if (ledPopPinned) ledPopHide(); });
  document.addEventListener("keydown", (e) => { if (e.key === "Escape" && !p.hidden) ledPopHide(); });
  document.addEventListener("scroll", () => ledPopPlace(), true);
  return p;
}
function ledPopShow(pill, r, pin) {
  clearTimeout(ledPopLeft);
  if (ledPopPinned && ledPopAt !== pill && !pin) return; // one pinned stays till it is let go
  const p = ledPopEl();
  if (ledPopAt !== pill) ledPopAt?.setAttribute("aria-expanded", "false");
  ledPopAt = pill;
  ledPopKey = pill.closest("tr")?.dataset.key || "";
  ledPopPinned = pin;
  pill.setAttribute("aria-expanded", "true");
  p.classList.toggle("pin", pin);
  p.replaceChildren(...ledPopBody(r));
  p.hidden = false;
  ledPopPlace();
}
function ledPopLeave() {
  clearTimeout(ledPopLeft);
  if (ledPopPinned) return;
  // a moment to move onto the card itself
  ledPopLeft = setTimeout(() => { if (!ledPopPinned && !$("#ledPop")?.matches(":hover") && document.activeElement !== ledPopAt) ledPopHide(); }, 120);
}
function ledPopHide() {
  clearTimeout(ledPopLeft);
  const p = $("#ledPop");
  if (p) p.hidden = true;
  ledPopAt?.setAttribute("aria-expanded", "false");
  ledPopAt = null;
  ledPopPinned = false;
}
// a pinned card whose row was drawn anew, as a refresh draws a row that
// changed, goes to the new row's pill rather than away
function ledPopKeep(root) {
  if (!ledPopPinned || ledPopAt?.isConnected || !ledPopKey) return;
  root.querySelector(`tr.led-row[data-key="${CSS.escape(ledPopKey)}"] .led-mp`)?.click();
}
// under its pill, or over it where the window ends; gone with its pill
function ledPopPlace() {
  const p = $("#ledPop");
  if (!p || p.hidden) return;
  if (!ledPopAt?.isConnected) return ledPopHide();
  const b = ledPopAt.getBoundingClientRect(), w = p.offsetWidth, h = p.offsetHeight;
  p.style.left = Math.max(8, Math.min(b.left - 8, innerWidth - w - 8)) + "px";
  p.style.top = (b.bottom + 6 + h > innerHeight - 8 && b.top - 6 - h > 8 ? b.top - 6 - h : b.bottom + 6) + "px";
}
function ledPopBody(r) {
  const as = ledServedAs(r), served = r.served || "";
  const head = el("h4", as === "swapped" ? "mis" : "");
  head.textContent = as === "swapped" ? "⚠ " + t("Served model: {model}", { model: served })
    : as === "renamed" ? t("Served model: {model} (the same model)", { model: served })
    : as === "picked" ? t("Served model: {model} (picked by auto)", { model: served })
    : as === "routed" ? t("Served model: {model} (picked by the group)", { model: served })
    : as === "same" ? "✓ " + t("The served model matches")
    : t("No served model");
  const dl = el("dl");
  const add = (k, v, cls) => dl.append(el("dt", "", k), el("dd", cls || "", v || "—"));
  add(t("Model requested"), r.req || "");
  add(t("Upstream request model"), r.sent || r.model || "");
  add(t("Served model"), served, as === "swapped" ? "mis" : "");
  if (r.upstream) add(t("Actual provider"), r.upstream);
  const local = r.source === "log";
  const why = as === "swapped" ? t("The model name the upstream returned doesn't match the upstream request model, under any spelling magpie recognizes. An alias or a dated version can also differ, so this warning alone doesn't prove the model was replaced.")
    : as === "renamed" ? t("The reply names the same model another way, such as with a date or version suffix: counted as the same model.")
    : as === "picked" ? t("auto was asked for, and the vendor picked this model.")
    : as === "routed" ? (window.routedWhy ? window.routedWhy({ model: r.model, served }) : "")
    : as === "same" ? t("The model sent and the one that answered are the same.")
    : local ? t("This one was imported from {agent}'s local session, whose record has no served model.", { agent: r.agentName || r.agent })
    : ledFailed_(r) ? t("The request failed with no response body, so there is no served model.")
    : t("The reply named no model.");
  const out = [head, dl, el("p", "", why)];
  if (local && r.model) out.push(el("p", "", t("Model recorded in the local session log; the outbound HTTP request was not captured.")));
  const field = as && LED_SERVED_FIELD[ledProtos(r)?.to];
  if (field) out.push(el("p", "rule", t("The served model is read from the reply's {field} ({protocol}).", { field: field[0], protocol: field[1] })));
  out.push(el("p", "rule", t("Not counted as a mismatch: only a date or version suffix, a vendor's own serving name, a relay's renaming, an alias listed in the provider's model list, the member a magpie group picked, auto.")));
  return out;
}

// the protocol a request was sent upstream in, told by the path it went
// out on, and the one its agent spoke when that was another: the
// endpoint reads "/v1/chat/completions → /v1/messages" for a request
// translated, the agent's own path alone for one sent as it came (蓝猫 on
// Discord). null for a request with no path kept, a session file's. Gemini's
// is generateContent, or streamGenerateContent streamed (Gemini CLI's,
// Vertex AI's).
const ledProtoOf = (path) => /\/messages\b/.test(path) ? "Anthropic" : /\/responses\b/.test(path) ? "Responses"
  : /\/chat\/completions\b/.test(path) ? "Chat" : /[gG]enerateContent|\/generate\b/.test(path) ? "Gemini" : "";
function ledProtos(r) {
  if (!r.ep || r.source === "log") return null;
  const [a, b] = String(r.ep).split(" → ");
  const from = ledProtoOf(a), to = b ? ledProtoOf(b) : from;
  if (!to) return null;
  return { from: from || to, to };
}
function ledProtoBadge(r) {
  const p = ledProtos(r);
  if (!p) return null;
  // "· WS" for one that went over the Responses WebSocket (matrix0487)
  const k = el("span", "src proto proto-" + p.to.toLowerCase(), (p.from !== p.to ? p.from + " → " + p.to : p.to) + (r.ws ? " · WS" : ""));
  k.title = p.from !== p.to ? t("The agent spoke {from}; sent upstream as {to}", p) : t("Sent upstream as {to}, as the agent spoke it", p);
  return k;
}

// a request that failed: told by its status, or, for one read from a
// session file, which records none, by the error that ended it
const ledFailed_ = (r) => r.status >= 400 || !!r.err;
const ledKey = (r) => [r.t, r.agent, r.model, r.rid, r.session, r.computer || ""].join("|");
const ledOpen = new Set(); // the rows opened, kept across a refresh

// what is known of one request beyond its row: the id its vendor gave it,
// the path it went to, and, if it failed, what the vendor said
function ledDetail(r, cols) {
  const dl = el("dl", "led-dl");
  const add = (name, value, cls) => {
    if (value === "" || value == null) return;
    dl.append(el("dt", "", t(name)), el("dd", cls || "", value));
  };
  if (ledFailed_(r)) {
    add("Status", r.status ? String(r.status) : "—", "bad");
    add("Error type", r.err_type, "bad");
    add(r.source === "log" ? "Error" : "Upstream said", r.err, "said");
  } else {
    // how it went, here as well as in the row's last column, which a narrow
    // window leaves out of sight (#799)
    add("Status", r.status ? String(r.status) : r.source === "log" ? t("Succeeded") : "");
  }
  if (Number.isFinite(r.ms) && r.ms > 0) add("Duration", (r.source === "log" ? "≈" : "") + ledTook(r.ms));
  // the way it was routed: the row's time links there too, which reads as
  // a time rather than a link (#799)
  // (with the Routing page switched off there is nowhere to see it)
  if (r.route_id && !featuresOff.has("routing")) {
    const go = el("button", "text led-route-link", t("View routing"));
    go.onclick = (e) => { e.stopPropagation(); window.openRoute(r.route_id, r.t).catch((err) => status(err.message, "err")); };
    const dd = el("dd");
    dd.append(go);
    dl.append(el("dt", "", t("Routing")), dd);
  }
  if (r.computerName) add("Computer", r.computerName);
  // the client's own name, for one the user counts as an agent (#1958)
  add("Client", r.client);
  // the columns a narrow window leaves out, shown only while it does (#860)
  const opt = (name, value) => {
    if (!value) return;
    add(name, value);
    dl.lastChild.classList.add("lc-opt");
    dl.lastChild.previousSibling.classList.add("lc-opt");
  };
  opt("Sent", r.model);
  opt("Effort", r.effort);
  // its tokens at every width, the cache's beside in and out: a prompt read
  // from the cache is told from one that missed it, whose input is the
  // whole of it, where the row's cache columns are out of sight (#1839).
  // In leaves the cache out, as Anthropic counts it.
  if (r.in || r.out || r.cache_read || r.cache_write || !ledFailed_(r)) {
    add("Tokens", t("{i} in · {o} out · {r} cache read · {w} cache creation", { i: ledNum(r.in || 0), o: ledNum(r.out || 0), r: ledNum(r.cache_read || 0), w: ledNum(r.cache_write || 0) }) + cacheTTLs(r, ledNum) + (r.cache_unknown ? " · " + t("The vendor doesn't count the cache") : ""), "led-tokens");
  }
  if (ledRowSpeed(r)) add("Speed", t("{n} tok/s", { n: ledNum(Math.round(ledRowSpeed(r))) }));
  else if (ledFloorSpeed(r)) add("Speed", "≥" + t("{n} tok/s", { n: ledNum(Math.round(ledFloorSpeed(r))) }));
  // what went up to the vendor and came back, its tries summed, and what
  // image files kept out of it; a row from before has none, and says nothing
  if (r.up_bytes > 0) add("Sent upstream", fmtBytes(r.up_bytes));
  // and what it was made of, for a row whose body magpie read
  if (r.up_bytes > 0 && r.up_parts) {
    const p = ledUpParts({ up_bytes: r.up_bytes, up_measured: r.up_bytes, up_system: r.up_parts.system, up_tools: r.up_parts.tools, up_images: r.up_parts.images });
    add("Made of", LED_UP_PARTS.filter(([k]) => p[k] > 0).map(([k, label]) => t(label) + " " + fmtBytes(p[k])).join(" · "));
  }
  if (r.down_bytes > 0) add("Received", fmtBytes(r.down_bytes));
  // and how many images they were, for a row that kept it (matrix0487)
  if (r.image_files_saved > 0) add("Saved by image files", r.image_files > 0 ? t(r.image_files === 1 ? "{size} ({n} image)" : "{size} ({n} images)", { size: fmtBytes(r.image_files_saved), n: ledNum(r.image_files) }) : fmtBytes(r.image_files_saved));
  add("Request ID", r.rid);
  add("Endpoint", r.ep);
  const protos = ledProtos(r);
  // and the Responses WebSocket it went over, whose Sent upstream is then
  // what the socket was sent: a kept one's new input (matrix0487)
  const proto = protos ? (protos.from !== protos.to ? protos.from + " → " + protos.to : protos.to) : "";
  if (proto || r.ws) add("Protocol", proto && r.ws ? proto + " · WebSocket" : proto || "WebSocket");
  // why the upstream said its reply ended, in its own words: a reply that
  // ended too soon is told apart by it (蓝猫 on Discord)
  add("Upstream stop reason", r.stop);
  // the provider an aggregator (OpenRouter …) said answered behind it
  add("Upstream provider", r.upstream);
  add("Session ID", r.session);
  // a call that isn't a turn of the conversation says what it was for, as
  // the agent named it: a subagent's, a title, an approval check… — a
  // model the conversation never picked reads as what it is (#714)
  if (r.kind) add("Called for", window.kindName ? window.kindName(r.kind) : r.kind);
  if (r.ttft_ms) add("First token", ledTook(r.ttft_ms));
  // of it, what came before the request went to the vendor, and the
  // vendor's wait from then to its first token. Before it, magpie's own
  // time is told apart from the tries that failed first, a wait for a
  // slot and connecting and sending the body (#1532: a vendor that held a
  // try ~100 s before its 503 read as 104 s in magpie); a record from
  // before they were kept has only the whole
  if (r.ttft_ms && r.sent_ms) {
    const split = r.own_ms != null;
    // of magpie's own, what went on masking it (Settings → Privacy)
    const masking = split && r.masking_ms > 0 ? Math.min(r.masking_ms, r.own_ms) : 0;
    if (masking) add("Masking", ledTook(masking));
    add("In magpie", ledTook((split ? r.own_ms : r.sent_ms) - masking));
    if (split) {
      if (r.retried_ms > 0) add("Tries that failed first", ledTook(r.retried_ms));
      if (r.queued_ms > 0) add("Waiting for a slot", ledTook(r.queued_ms));
      const sending = r.sent_ms - r.own_ms - (r.retried_ms || 0) - (r.queued_ms || 0);
      if (sending > 0) add("Connecting and sending", ledTook(sending));
    }
    add("Vendor's first token", ledTook(Math.max(0, r.ttft_ms - r.sent_ms)));
  }
  if (r.reasoning) add("Reasoning tokens", ledNum(r.reasoning));
  if (r.session_provider) add("Recorded provider ID", r.session_provider);
  if (r.session_account) add("Session account", r.session_account);
  if (r.source === "log" && r.session_account && r.session_official_login) add("Login method", t("Official login"));
  if (r.pricing_model) add("API price reference", r.pricing_model);
  // with the archive on, a request it has no copy of says so: from before
  // it was on, or not through the gateway
  if (!r.archive && !r.computer && (providers?.gateway?.archive?.on ?? state.settings?.requestArchive)) add("Request archive", t("Not archived"), "muted");
  if (r.source === "log") add("Data source", t("Read from the agent's session file. The account is shown only when local metadata identifies it; no service provider is inferred."), "muted");
  const tr = el("tr", "led-detail");
  const td = el("td");
  td.colSpan = cols;
  const box = el("div", "led-box");
  box.append(dl.childElementCount ? dl : el("span", "faint", t("Nothing more was kept of this request")));
  // the call as the request archive kept it, when it was on (#447)
  if (r.archive) {
    const ab = el("div", "led-archive");
    const draw = () => ab.replaceChildren(archivePanel(r.archive, "led|" + ledKey(r), draw));
    draw();
    box.append(ab);
  } else if (r.route_id && !r.handed_on && !r.computer && r.source !== "log") {
    // without it, what went and came back while the gateway's last calls
    // still hold them (#1521); a try handed on gave its place to the next
    const bx = el("div", "led-bodies");
    ledBodies(r.route_id, bx);
    box.append(bx);
  }
  // what was said: read from the agent's session file, when the row is
  // opened; one made on another computer has its files there, and sync
  // brings none of what was said
  const cx = el("div", "led-cx");
  if (r.computer) {
    cx.append(el("p", "cx-none", t("What was said stays on {computer}: sync shares the usage alone.", { computer: r.computerName || r.computer })));
  } else {
    cx.append(el("p", "cx-none", t("Loading…")));
    ledLoadContent(r).then((c) => {
      if (!cx.isConnected) return;
      cx.replaceChildren(ledContentBox(c));
      // the conversation an agy request the gateway logged was found in:
      // agy sends no session header (wodtroz on X)
      if (c.session && !r.session) add("Session ID", c.session);
    });
  }
  box.append(cx);
  td.append(box);
  tr.append(td);
  tr.dataset.key = ledKey(r);
  return tr;
}

// A request's bodies, from the gateway's recent calls: the last 40, in
// memory only. Read once a row is opened and kept while the list is
// looked at, so the list read anew doesn't ask again; one let go of says
// how to keep them, as Routing's does, and is asked again once the row is
// opened again.
const ledBodiesGot = new Map(); // route id → its bodies, { gone } while its row is open, or the promise of them; the last 20
function ledBodies(id, bx) {
  let got = ledBodiesGot.get(id);
  if (!got) {
    if (ledBodiesGot.size >= 20) ledBodiesGot.delete(ledBodiesGot.keys().next().value);
    got = fetch("api/gateway/call?route=" + encodeURIComponent(id), { cache: "no-store" })
      .then(async (res) => (res.status === 404 ? { gone: true } : res.ok ? res.json() : { error: (await res.json().catch(() => null))?.error || res.statusText || String(res.status) }))
      .catch((e) => ({ error: e.message }))
      .then((b) => { if (ledBodiesGot.get(id) === got) ledBodiesGot.set(id, b); return b; });
    ledBodiesGot.set(id, got);
  }
  const draw = (b) => {
    if (b.gone) return bx.replaceChildren(el("p", "cx-none", t("magpie keeps the request and response of only the last 40 requests, until it quits. To keep every request's, turn on Request archive at the top of Usage › Requests.")));
    if (b.error) {
      const again = el("button", "text", t("Try again"));
      again.onclick = () => { ledBodiesGot.delete(id); ledBodies(id, bx); };
      return bx.replaceChildren(el("div", "call-archive-err", t(b.error)), again);
    }
    const grid = el("div", "call-details");
    grid.append(
      callBodyPanel("Request Body", b.requestBody, b.requestTruncated, undefined, "led|" + id + "|req"),
      callBodyPanel("Response Body", b.responseBody, b.responseTruncated, "led|" + id),
    );
    bx.replaceChildren(grid);
  };
  if (!(got instanceof Promise)) return draw(got);
  bx.replaceChildren(el("p", "cx-none", t("Fetching…")));
  got.then((b) => { if (bx.isConnected) draw(b); });
}

// What was said in a request — what its agent was given, and what came back —
// is in the agent's own session file, and read from it when a row is opened
// (the server finds the call by its session and time); magpie keeps no copy.
// What came is kept here while the list is looked at, so a row opened again, or
// drawn again as the list is read anew, doesn't ask again.
const ledContent = new Map();
function ledLoadContent(r) {
  const key = ledKey(r);
  if (!ledContent.has(key)) {
    if (ledContent.size > 60) ledContent.delete(ledContent.keys().next().value);
    const t0 = new Date(r.t).getTime();
    // a call of a session file is at its own time; a request the gateway logged began
    // a little before the file wrote it, and the call is in the span it took
    const [a, b] = r.source === "log" ? [t0 - 1, t0 + 1] : [t0 - 5e3, t0 + (r.ms || 0) + 30e3];
    // the window can hold the next calls of a quick tool loop too: the one that
    // ended nearest the request's own end is its call
    const at = r.source === "log" ? t0 : t0 + (r.ms || 0);
    const session = r.native_session || r.session || "";
    const q = new URLSearchParams({ agent: r.agent, session, from: new Date(a).toISOString(), to: new Date(b).toISOString(), at: new Date(at).toISOString() });
    // a request the gateway logged with no session (agy sends none) is
    // found by its counts, as Usage pairs it with the agent's own step
    if (!session && r.source !== "log") for (const k of ["in", "out", "cache_read", "cache_write"]) if (r[k]) q.set(k, r[k]);
    const pending = api("usage/requests/content?" + q).catch(() => ({ found: false, why: "read" })).then((c) => {
      if (!c.found && ledContent.get(key) === pending) ledContent.delete(key);
      return c;
    });
    ledContent.set(key, pending);
  }
  return ledContent.get(key);
}
const LED_WHY = {
  session: "No session was named with this request, so its session file can't be found",
  // the agents whose files say what was said in each request, as the server names them
  agent: "magpie reads what was said in a request from the session files of {agents}",
  off: "Reading this agent's session files is turned off in Settings › Privacy",
  missing: "This request isn't in the agent's session files: they may be deleted, moved, or not written yet",
  read: "The session file couldn't be read",
};
function ledContentBox(c) {
  const box = el("div", "cx");
  if (!c.found) {
    const agents = new Intl.ListFormat(intlLang(), { type: "conjunction" }).format(c.readers || []);
    box.append(el("p", "cx-none", t(LED_WHY[c.why] || LED_WHY.read, { agents })));
    // its whole conversations are read, on the Sessions page
    if (c.why === "agent" && c.sessions) box.append(el("p", "cx-none", t("This agent's conversations are on the Sessions page")));
    return box;
  }
  for (const [name, parts] of [["Input", c.input || []], ["Output", c.output || []]]) {
    const sec = el("section", "cx-sec");
    sec.append(el("h4", "", t(name)));
    if (!parts.length) sec.append(el("p", "cx-none", t("Nothing was said here")));
    for (const p of parts) sec.append(ledSaid(p));
    box.append(sec);
  }
  if (c.cut) box.append(el("p", "cx-none", t("There was more than is shown here")));
  box.append(el("p", "cx-src", t("Read from the agent's session file; magpie keeps no copy")));
  return box;
}

// ---- the totals and the trend over the requests listed
//
// A strip of four totals, then the trend of one metric — tokens, cost or
// requests — as columns by the hour, day or week, each told apart by provider,
// agent or model, beside a ranking of the same: which is the chart's legend
// and a way in (a click on a provider or agent lists only its requests). The
// server sums it all (the ledger's "series" and "by"); the tray panel's Usage
// tab draws the same from the same answer.

// the window's chart can also say how fast the replies came (#860),
// how long the first token took, and how many bytes went up and came back
const LED_TREND = [...LED_METRICS, ["speed", "Speed"], ["ttft", "First token"], ["traffic", "Traffic"]];
// "modelAt" is a model at the provider it went to, so one model's speed at
// each provider is ranked side by side (inaction on Discord); "callerKey"
// the gateway key that made it, "none" for calls with none, offered while
// the period has a key's calls (#2521)
const LED_SPLITS = [["model", "Model"], ["modelAt", "Model · provider"], ["provider", "Provider"], ["agent", "Agent"], ["callerKey", "Gateway key"]];
// cacheTTLs: a call's cache writes split by how long they are kept, where
// some were for an hour (Anthropic bills those at 2× input, 5 minutes'
// at 1.25×); nothing when none were
function cacheTTLs(x, fmt) {
  const h = Math.min(x.cache_write_1h || 0, x.cache_write || 0);
  return h ? " · " + t("{m} for 5 minutes, {h} for an hour", { m: fmt(x.cache_write - h), h: fmt(h) }) : "";
}
// the rail's thumb drags the ranking; a click on the rail takes it there
function ledRail(rail, box) {
  box.rail = rail;
  rail.onpointerdown = (e) => {
    if (e.button !== 0) return;
    e.preventDefault();
    const end = box.scrollHeight - box.clientHeight, thumb = rail.firstChild.offsetHeight, room = rail.clientHeight - thumb;
    if (end <= 0 || room <= 0) return;
    if (e.target !== rail.firstChild) {
      // the thumb's middle to where the rail was clicked
      const y = e.clientY - rail.getBoundingClientRect().top - thumb / 2;
      box.scrollTop = (Math.max(0, Math.min(room, y)) / room) * end;
    }
    const y0 = e.clientY, top0 = box.scrollTop;
    rail.setPointerCapture(e.pointerId);
    rail.classList.add("drag");
    rail.onpointermove = (m) => { box.scrollTop = top0 + ((m.clientY - y0) / room) * end; };
    rail.onpointerup = rail.onpointercancel = () => {
      rail.classList.remove("drag");
      rail.onpointermove = rail.onpointerup = rail.onpointercancel = null;
    };
  };
}

// the request list's status filter: "" for all, "failed", "retried" or
// "mismatch" (the reply named another model), one at a time
const ledStatusOf = () => ledMis ? "mismatch" : ledFailed ? "failed" : ledRetried ? "retried" : "";
function ledShowStatus(to) {
  if (to === ledStatusOf()) return;
  ledFailed = to === "failed";
  ledRetried = to === "retried";
  ledMis = to === "mismatch";
  ledOffset = 0;
  loadLedger().catch((e) => status(e.message, "err"));
}

// each MCP tool's calls in the period, while the purpose picks the tool
// calls (tomtanir and lyl50478600 on X): how many, how often, how many
// failed, the most called first (usage.ToolCalls). Their rows are below.
function drawLedTools(l) {
  const box = $("#ledTools");
  if (!box) return;
  const list = l.tools || [];
  box.hidden = !list.length;
  box.replaceChildren();
  if (box.hidden) return;
  const head = el("div", "led-bar");
  head.append(el("b", "led-spd-t", t("Tool calls")));
  const table = el("table", "led-spd led-tools by-prov");
  const hr = el("tr");
  for (const [label, cls] of [["Tool", "nm"], ["Calls", "n"], ["Per day", "n"], ["Failed", "n"]]) hr.append(el("th", cls, t(label)));
  const thead = el("thead");
  thead.append(hr);
  const body = el("tbody");
  const rate = (n) => n.toLocaleString(intlLang(), { maximumFractionDigits: n < 10 ? 1 : 0 });
  for (const x of list) {
    const tr = el("tr");
    const name = el("td", "nm", x.tool || "—");
    const server = el("div", "led-spd-prov", x.server || "magpie");
    name.append(server);
    name.title = (x.tool || "—") + " · " + server.textContent;
    const fail = el("td", "n" + (x.failed ? " off" : " faint"), ledNum(x.failed || 0));
    fail.title = t("{n} of {m} failed", { n: ledNum(x.failed || 0), m: ledNum(x.calls) });
    tr.append(name, el("td", "n", ledNum(x.calls)), el("td", "n", rate(x.per_day || 0)), fail);
    body.append(tr);
  }
  table.append(thead, body);
  const scroll = el("div", "led-spd-scroll");
  scroll.append(table);
  box.append(head, scroll);
}

// ---- what the bytes sent upstream were made of
let ledUpOpen = false;
try { ledUpOpen = localStorage.getItem("magpie.ledUp") === "1"; } catch {}
const LED_UP_PARTS = [
  ["conv", "Conversation", "c1"],
  ["tools", "Tool definitions", "c2"],
  ["system", "System prompt", "c3"],
  ["images", "Images", "c4"],
  ["rest", "Not measured", ""],
];
function ledUpParts(x) {
  const sys = x.up_system || 0, tools = x.up_tools || 0, images = x.up_images || 0;
  const measured = Math.min(x.up_measured || 0, x.up_bytes || 0);
  return { conv: Math.max(0, measured - sys - tools - images), tools, system: sys, images, rest: Math.max(0, (x.up_bytes || 0) - measured) };
}
const ledUpEach = (x) => (x.up_calls > 0 ? (x.up_bytes || 0) / x.up_calls : 0);
function drawLedUp(l, entering) {
  const box = $("#ledUp");
  if (!box) return;
  box.hidden = !ledUpOpen || !(l.up_bytes > 0) || ledVia === "direct" || ledVia === "reported";
  box.replaceChildren();
  if (box.hidden) return;
  const head = el("div", "led-bar");
  head.append(el("b", "led-spd-t", t("Sent upstream")), el("span", "grow"));
  const each = ledUpEach(l);
  if (each) head.append(el("span", "led-up-each", t("≈ {size} a request", { size: fmtBytes(each) })));
  const close = el("button", "text led-up-x", "×");
  close.type = "button";
  close.setAttribute("aria-label", t("Close"));
  close.onclick = () => ledUpToggle(false);
  head.append(close);
  const note = el("p", "led-up-note", t("Each request sends the whole conversation again, with the system prompt and the tools' definitions, so a request's bytes grow with its context."));
  const parts = ledUpParts(l);
  const bar = el("div", "led-up-bar");
  bar.setAttribute("role", "img");
  const legend = el("div", "led-up-legend");
  const said = [];
  for (const [key, label, c] of LED_UP_PARTS) {
    const n = parts[key];
    if (!(n > 0)) continue;
    const share = n / l.up_bytes;
    const seg = el("i", "led-up-seg " + key);
    if (c) seg.style.background = "var(--" + c + ")";
    seg.style.flexGrow = String(share);
    seg.title = t(label) + ": " + fmtBytes(n) + " (" + (100 * share).toFixed(1) + "%)";
    bar.append(seg);
    const item = el("span", "led-up-key " + key);
    const dot = el("i", "dot");
    if (c) dot.style.background = "var(--" + c + ")";
    item.append(dot, el("span", "", t(label)), el("b", "", fmtBytes(n)), el("span", "pc", (100 * share < 1 ? "<1" : Math.round(100 * share)) + "%"));
    if (key === "rest") item.title = t("Requests whose body magpie didn't read: a Responses WebSocket's turns, and bodies it couldn't take apart");
    legend.append(item);
    said.push(t(label) + " " + fmtBytes(n));
  }
  bar.setAttribute("aria-label", said.join(", "));
  const lists = el("div", "led-up-lists");
  for (const [dim, title] of [["agent", "Agent"], ["model", "Model"]]) {
    const rows = (l.by?.[dim] || []).filter((s) => s.up_bytes > 0).sort((a, b) => b.up_bytes - a.up_bytes);
    if (!rows.length) continue;
    const table = el("table", "led-spd led-up-by");
    const hr = el("tr");
    hr.append(el("th", "nm", t(title)), el("th", "n", t("Bytes sent")), el("th", "n", t("Per request")));
    const thead = el("thead");
    thead.append(hr);
    const body = el("tbody");
    const top = rows[0].up_bytes;
    for (const s of rows.slice(0, 8)) {
      const tr = el("tr");
      const nm = el("td", "nm");
      const name = s.name || s.id || "—";
      nm.append(el("span", "", dim === "agent" ? t(name) : name));
      nm.title = name;
      const meter = el("i", "led-up-meter");
      meter.style.width = (100 * s.up_bytes / top).toFixed(1) + "%";
      nm.append(meter);
      tr.append(nm, el("td", "", fmtBytes(s.up_bytes)), el("td", ledUpEach(s) ? "" : "faint", ledUpEach(s) ? fmtBytes(ledUpEach(s)) : "—"));
      body.append(tr);
    }
    table.append(thead, body);
    lists.append(table);
  }
  box.append(head, note, bar, legend, lists);
  if (entering && box.animate) {
    const still = calm();
    box.animate([{ opacity: 0, transform: still ? "none" : "translateY(-4px)" }, { opacity: 1, transform: "none" }], { duration: 200, easing: "cubic-bezier(.23, 1, .32, 1)" });
  }
}
let ledUpLast = null;
function ledUpToggle(open) {
  ledUpOpen = open;
  try { localStorage.setItem("magpie.ledUp", open ? "1" : "0"); } catch {}
  for (const b of document.querySelectorAll("#ledTraffic .led-up-open")) b.setAttribute("aria-expanded", String(open));
  if (ledUpLast) drawLedUp(ledUpLast, open);
  if (!open) $("#ledTraffic .led-up-open")?.focus({ preventScroll: true });
}

const OV_ICO_TRAFFIC = "M3 5.5h10M10.5 3 13 5.5 10.5 8M13 10.5H3M5.5 8 3 10.5 5.5 13";
let ledTrafficHasBytes = false;
function renderLedTraffic(l) {
  const bar = $("#ledTraffic");
  if (!bar) return;
  const allow = ledVia !== "direct" && ledVia !== "reported";
  const hasBytes = allow && (l.up_bytes > 0 || l.down_bytes > 0);
  ledTrafficHasBytes = hasBytes;
  const flowOk = ledFlowAllowed();
  if (!flowOk) ledFlowStop();
  bar.replaceChildren();
  if (!allow) {
    bar.hidden = true;
    return;
  }

  const main = el("div", "led-t-main");
  const title = el("span", "led-t-k");
  title.append(svg(OV_ICO_TRAFFIC, 14, 1.5), el("span", "", t("Gateway traffic")));
  main.append(title);

  // Only show the compact scope badge when part of the current view has no gateway bytes
  let counted = 0;
  if (l.up_calls > 0 && l.calls > 0 && l.up_calls < l.calls) counted = l.up_calls;
  else if (!l.up_calls && ledVia === "" && l.calls > 0 && l.through?.calls > 0 && l.through.calls < l.calls && (l.direct?.calls > 0 || l.reported?.calls > 0)) counted = l.through.calls;
  if (hasBytes && counted > 0) {
    const canFilter = ledVia !== "through" && ((l.direct?.calls || 0) > 0 || (l.reported?.calls || 0) > 0);
    const label = t("{n}/{total} via gateway", { n: ledNum(counted), total: ledNum(l.calls) });
    const tip = t("Traffic counts only the {n} of {total} requests routed through the gateway. Click to show only gateway requests.", { n: ledNum(counted), total: ledNum(l.calls) });
    if (canFilter) {
      const chip = el("button", "led-t-scope", label);
      chip.type = "button";
      chip.title = tip;
      chip.onclick = () => {
        ledVia = "through";
        ledOwn("via");
        ledOffset = 0;
        loadLedger().catch((e) => status(e.message, "err"));
      };
      main.append(chip);
    } else {
      const chip = el("span", "led-t-scope", label);
      chip.title = tip;
      main.append(chip);
    }
  }

  if (hasBytes) {
    const io = el("span", "parts led-io");
    io.append(...usageParts(["↑ " + fmtBytes(l.up_bytes || 0), "↓ " + fmtBytes(l.down_bytes || 0), ...(l.image_files_saved > 0 ? [t("{n} saved by image files", { n: fmtBytes(l.image_files_saved) })] : [])]));
    io.title = t("Sent upstream") + ": " + ledNum(l.up_bytes || 0) + " B\n" + t("Received") + ": " + ledNum(l.down_bytes || 0) + " B";
    main.append(io);
  }

  const act = el("div", "led-t-act");
  if (flowOk) act.append(ledFlowLine());
  if (hasBytes && l.up_bytes > 0) {
    const b = el("button", "led-up-open");
    b.type = "button";
    b.title = t("What the bytes sent upstream were made of");
    b.setAttribute("aria-controls", "ledUp");
    b.setAttribute("aria-expanded", String(ledUpOpen));
    b.append(el("span", "", t("Upload breakdown")), el("span", "chev", "▾"));
    b.onclick = () => ledUpToggle(!ledUpOpen);
    act.append(b);
  }

  bar.append(main);
  if (act.childNodes.length) bar.append(act);
  bar.hidden = !(hasBytes || (flowOk && !!ledFlow.text));
}

function renderLedgerDash(l) {
  drawLedTools(l);
  const dash = $("#ledDash");
  dash.hidden = !l.total && !l.day;
  if (dash.hidden) return;
  ledUpLast = l;
  drawLedUp(l);
  const total = allTokens(l);
  // of the calls whose vendor counted the cache: none when no call's was (#3464)
  const rate = cacheHitOf(l);
  const strip = $("#ledKpi");
  strip.replaceChildren();

  const card = (ico, icoCls, label, rightEl, mainNodes, title) => {
    const b = el("div", "blk");
    if (title) b.title = title;
    const l1 = el("div", "ov-l1");
    const tl = el("span", "ov-title");
    tl.append(ovIcon(ico, icoCls), el("span", "k", t(label)));
    l1.append(tl);
    if (rightEl) l1.append(rightEl);
    const l2 = el("div", "ov-l2");
    l2.append(...mainNodes);
    b.append(l1, l2);
    strip.append(b);
    return b;
  };
  const line = (...parts) => { const s = el("span", "sub"); s.append(...parts); return s; };
  const jumps = (...parts) => { const s = line(...parts); s.classList.add("jumps"); return s; };
  const jump = (text, to, title, pillCls) => {
    const b = el("button", (pillCls ? "ov-pill " + pillCls + " " : "") + "led-jump" + (to === "failed" ? " bad" : "") + (ledStatusOf() === to ? " on" : ""), text);
    b.type = "button";
    b.title = title;
    b.setAttribute("aria-pressed", ledStatusOf() === to ? "true" : "false");
    b.onclick = () => ledShowStatus(ledStatusOf() === to ? "" : to);
    return b;
  };

  // 1. Requests & cost (with clickable failed/retried jump filters)
  const c = fmtCost(l);
  const reqBadge = l.errors
    ? jump(t("{n} failed", { n: ledNum(l.errors) }), "failed", t("Show only the failed requests"), "ov-bad")
    : el("span", "ov-pill ov-ok", t("none failed"));
  const reqMain = [
    el("b", "v", ledNum(l.calls)),
    el("em", "", t(l.calls === 1 ? "request" : "requests")),
    el("span", "ov-right-money" + (c ? "" : " faint"), c ? "≈" + c : "—"),
  ];
  const reqCard = card(OV_ICO_COST, "ico-green", "Requests & cost", reqBadge, reqMain, l.unpriced ? unpricedCallsWhy(l.unpriced) : "");
  if (l.errors || l.retried) {
    const subParts = [];
    if (l.errors) subParts.push(t("{p} succeeded", { p: (100 * (1 - l.errors / l.calls)).toFixed(1) + "%" }));
    if (l.retried) {
      if (subParts.length) subParts.push(" · ");
      subParts.push(jump(t("{n} answered on a retry", { n: ledNum(l.retried) }), "retried", t("Show only the requests answered on a retry")));
    }
    if (l.unpriced) {
      if (subParts.length) subParts.push(" · ");
      subParts.push(t("{n} unpriced", { n: ledNum(l.unpriced) }));
    }
    reqCard.append(jumps(...subParts));
  } else {
    reqCard.append(line(l.unpriced ? t(l.unpriced === 1 ? "{n} call had no known price and is not counted" : "{n} calls had no known price and are not counted", { n: l.unpriced }) : t("effective prices")));
  }
  renderLedTraffic(l);

  // 2. Tokens (Requests totals always include cache)
  const tokMain = [el("b", "v", fmtN(total))];
  if (l.reasoning) tokMain.push(el("em", "", t("{n} reasoning", { n: fmtN(l.reasoning) })));
  const tokCard = card(OV_ICO_TOK, "ico-blue", "Tokens", el("span", "ov-pill ov-muted", t("With cache")), tokMain, ledNum(total));
  const tokParts = line(...usageParts([t("{a} in · {b} out", { a: fmtN(l.input), b: fmtN(l.output) }), t("{a} cache", { a: fmtN(l.cache_read + l.cache_write) })]));
  tokParts.classList.add("parts");
  tokCard.append(tokParts);

  // 3. Cache hit rate (meter + write count + optional left-out note)
  const hitBadge = l.cache_read ? el("span", "ov-pill ov-muted", t("{r} read", { r: fmtN(l.cache_read) })) : null;
  const hitCard = card(OV_ICO_CACHE, "ico-cyan", "Cache hit rate", hitBadge, [el("b", "v", rate === null ? "—" : (100 * rate).toFixed(1) + "%")], t("The share of the prompt read from the cache"));
  const meterRow = el("div", "ov-meter-row");
  const meter = el("div", "meter"), fill = el("i");
  fill.style.width = Math.max(0, Math.min(100, 100 * (rate || 0))).toFixed(1) + "%";
  meter.append(fill);
  meterRow.append(meter, el("span", "ov-meter-txt", t("{w} write", { w: fmtN(l.cache_write) })));
  hitCard.append(meterRow);
  if (cacheLeftOut(l)) hitCard.append(line(cacheLeftOut(l)));

  // 4. Speed & TTFT (keeps ledGroupSpeed semantics and detailed tooltip)
  const gs = ledGroupSpeed(l);
  const ttftMs = ledTTFT(l);
  const timedLabel = l.timed ? t(l.timed === 1 ? "{k} timed reply" : "{k} timed replies", { k: ledNum(l.timed) }) : "";
  const speedBadgeText = gs?.mainParts[1]?.trim() || timedLabel;
  const speedBadge = speedBadgeText ? el("span", "ov-pill ov-muted", speedBadgeText) : null;
  const speedMain = [el("b", "v", gs ? gs.mainParts[0] : (ttftMs ? ledTook(ttftMs) : "—"))];
  const speedTitle = [gs?.title, t("Output tokens a second after the first, over the streamed replies") + ". " + t("A reply that reasoned counts only its answer, from its first text: the reasoning was written before the stream showed it") + ". " + t("No answer text: speed includes reasoning only when visible reasoning streamed; hidden reasoning has no speed")].filter(Boolean).join("\n");
  const speedCard = card(OV_ICO_SPEED, "ico-amber", "Speed & TTFT", speedBadge, speedMain, speedTitle);
  const speedSubs = [];
  if (ttftMs) {
    speedSubs.push(t("first token in {ms} on average", { ms: ledTook(ttftMs) }));
    if (timedLabel && timedLabel !== speedBadgeText) speedSubs.push(timedLabel);
  } else if (!gs) {
    speedSubs.push(t("no streamed replies timed"));
  }
  if (gs?.other) speedSubs.push(gs.other);
  if (speedSubs.length) speedCard.append(Object.assign(line(speedSubs.join(" · ")), { className: "sub ttft" }));

  drawLedTrend();
}

// ---- how fast the gateway's traffic flows now
const LED_FLOW_EVERY = 1000, LED_FLOW_SPAN = 3000;
const ledFlow = { samples: [], timer: 0, text: "", reading: false };
function ledFlowAllowed() {
  if (ledVia === "direct" || ledVia === "reported") return false;
  const today = sessISO(new Date());
  if (ledDay && ledDay !== today) return false;
  const range = periodDays(period);
  if (range && range.to && range.to < today) return false;
  return true;
}
function ledFlowLine() {
  const s = el("span", "led-rate");
  s.hidden = !ledFlow.text;
  const dot = el("i", "dot");
  dot.setAttribute("aria-hidden", "true");
  s.append(dot, el("span", "live-k", t("Live")), el("span", "live-v", ledFlow.text));
  ledFlowStart();
  return s;
}
function ledFlowShow(text) {
  ledFlow.text = text;
  for (const s of document.querySelectorAll("#ledTraffic .led-rate")) {
    const v = s.querySelector(".live-v");
    if (v && v.textContent !== text) v.textContent = text;
    s.hidden = !text;
  }
  const bar = $("#ledTraffic");
  if (bar && ledVia !== "direct" && ledVia !== "reported") {
    bar.hidden = !(ledTrafficHasBytes || !!text);
  }
}
const ledFlowOn = () => view === "usage" && usageTab === "requests" && !document.hidden && ledFlowAllowed();
function ledFlowStart() {
  if (ledFlow.timer || !ledFlowOn()) return;
  ledFlow.timer = setInterval(ledFlowTick, LED_FLOW_EVERY);
  ledFlowTick();
}
function ledFlowStop() {
  clearInterval(ledFlow.timer);
  ledFlow.timer = 0;
  ledFlow.samples = [];
  ledFlowShow("");
}
async function ledFlowTick() {
  if (!ledFlowOn()) return ledFlowStop();
  if (ledFlow.reading) return;
  ledFlow.reading = true;
  let x;
  try { x = await api("usage/traffic"); } catch { x = null; } finally { ledFlow.reading = false; }
  if (!ledFlow.timer) return;
  if (!(x?.up >= 0 && x?.down >= 0)) { ledFlow.samples = []; return ledFlowShow(""); }
  const now = performance.now(), ss = ledFlow.samples;
  if (ss.length && (x.up < ss.at(-1).up || x.down < ss.at(-1).down)) ss.length = 0;
  ss.push({ at: now, up: x.up, down: x.down });
  while (ss.length > 2 && now - ss[1].at >= LED_FLOW_SPAN) ss.shift();
  const a = ss[0], dt = (now - a.at) / 1000;
  const up = dt > 0 ? (x.up - a.up) / dt : 0, down = dt > 0 ? (x.down - a.down) / dt : 0;
  if (!(x.requests > 0) && !(up > 0) && !(down > 0)) return ledFlowShow("");
  const rate = (v) => t("{n}/s", { n: fmtBytes(Math.round(v)) });
  ledFlowShow(dt > 0 ? "↑ " + rate(up) + " · ↓ " + rate(down) : "");
}
document.addEventListener("visibilitychange", () => { if (document.hidden) ledFlowStop(); else if ($("#ledTraffic .led-rate")) ledFlowStart(); });

// the chart's two looks, as a pair of icons beside the metrics: columns
// (the default) or lines
const LED_STYLES = [["bars", "Bar chart", "M3.5 13V8.5M8 13V3.5M12.5 13V6.5"], ["line", "Line chart", "M2.5 11.5 6 7.5l3 2.5 4.5-6"]];
function ledStyle(host) {
  const cur = ledLine ? "line" : "bars";
  host.setAttribute("role", "group");
  host.setAttribute("aria-label", t("Chart style"));
  host.replaceChildren();
  for (const [id, name, d] of LED_STYLES) {
    const b = el("button", "opt" + (id === cur ? " on" : ""));
    b.type = "button";
    b.dataset.style = id;
    b.title = t(name);
    b.setAttribute("aria-label", t(name));
    b.setAttribute("aria-pressed", id === cur ? "true" : "false");
    b.append(svg(d, 14, 1.7));
    b.onclick = () => {
      if (id === cur) return;
      ledLine = id === "line";
      try { localStorage.setItem("magpie.ledChart", id); } catch {}
      drawLedTrend();
    };
    host.append(b);
  }
  slide(host, "ledStyle");
}

// The chart as lines (drawLedColumns' box.drawn): the columns drawn on its
// axis are taken away and each one told apart becomes a line through its
// points. Tokens, cost and requests stay stacked, each line where its part
// of the column ended, with its band softly filled under it, so the top
// line is the total as the column's top was; speeds don't add up, so each
// model's line is at its own speed, broken where it had none, over the
// point's own speed dashed. The tooltip, the hover, a day's pick and the
// ranking's emphasis are drawLedColumns' own, over the same slots.
// A smooth line through points [x, y], as d3's curveMonotoneX draws it
// (Fritsch–Carlson): it bends between points but never past one, so a
// quiet hour isn't drawn dipping under zero or a peak over its value.
// "from" starts it ("M", or "L" to go on from where a path is).
function ledCurve(ps, from = "M") {
  const n = ps.length, f = (v) => v.toFixed(1);
  if (!n) return "";
  let d = from + f(ps[0][0]) + " " + f(ps[0][1]);
  if (n === 1) return d;
  const s = [], m = [];
  for (let i = 0; i < n - 1; i++) s.push((ps[i + 1][1] - ps[i][1]) / (ps[i + 1][0] - ps[i][0]));
  for (let i = 1; i < n - 1; i++) {
    const h0 = ps[i][0] - ps[i - 1][0], h1 = ps[i + 1][0] - ps[i][0], p = (s[i - 1] * h1 + s[i] * h0) / (h0 + h1);
    m[i] = s[i - 1] * s[i] <= 0 ? 0 : (Math.sign(s[i - 1]) + Math.sign(s[i])) * Math.min(Math.abs(s[i - 1]), Math.abs(s[i]), Math.abs(p) / 2);
  }
  m[0] = n > 2 ? (3 * s[0] - m[1]) / 2 : s[0];
  m[n - 1] = n > 2 ? (3 * s[n - 2] - m[n - 2]) / 2 : s[0];
  for (let i = 0; i < n - 1; i++) {
    const [xa, ya] = ps[i], [xb, yb] = ps[i + 1], dx = (xb - xa) / 3;
    d += "C" + f(xa + dx) + " " + f(ya + dx * m[i]) + " " + f(xb - dx) + " " + f(yb - dx * m[i + 1]) + " " + f(xb) + " " + f(yb);
  }
  return d;
}

function ledLines(g, Y, x0, slot, segs) {
  const l = ledger, pts = l?.series || [], metric = ledMetric, split = ledSplit;
  for (const r of segs) r.remove();
  segs.length = 0;
  if (!l) return;
  const speed = ledMean(metric);
  const { top } = ledCategories(l.chartBy ? { by: l.chartBy } : l, split, metric);
  const X = (i) => x0 + slot * i, dot = slot >= 12 ? 4.5 : 3;
  const at = (i, v) => [X(i), Y(v)];
  // stacked, each one goes under those before it, so a band never covers
  // the line under it
  let head = null;
  const totals = pts.map((p) => ledValue(metric, p));
  // one series: its line, the dots at its points and the band under it
  const series = (key, color, vals, base, dashed) => {
    const s = sv("g", { class: "col ln", "data-k": key, "data-day": l.day || "", "data-color": color }, { stroke: color });
    // each unbroken run is one smooth curve; a point alone in its run has
    // no line to sit on, so it is a dot
    let line = "", dots = "", run = [];
    const end = () => {
      if (run.length === 1 && !dashed) dots += "M" + run[0][0].toFixed(1) + " " + run[0][1].toFixed(1) + "h0";
      line += ledCurve(run);
      run = [];
    };
    vals.forEach((v, i) => { if (v == null) end(); else run.push(at(i, v)); });
    end();
    if (!line) return;
    if (base) {
      const up = ledCurve(vals.map((v, i) => at(i, v)));
      const down = ledCurve(base.map((v, i) => at(i, v)).reverse(), "L");
      s.append(sv("path", { d: up + down + "Z", class: "band" }, { fill: color }));
    }
    s.append(sv("path", { d: line, class: "line" + (dashed ? " all" : "") }));
    if (dots) s.append(sv("path", { d: dots, class: "dots" }, { strokeWidth: dot }));
    head = g.insertBefore(s, speed ? null : head);
    segs.push(s);
  };
  if (speed) {
    series("\0all", "var(--muted)", totals.map((v) => (v > 0 ? v : null)), null, true);
    for (const c of top) series(c.id, c.color, pts.map((p) => ledPart(metric, p.by?.[split]?.[c.id] || {}) || null));
    return;
  }
  // from the bottom up: each one's part on what is under it, "Other" last
  let under = pts.map(() => 0);
  const parts = top.map((c) => [c.id, c.color, pts.map((p) => ledPart(metric, p.by?.[split]?.[c.id] || {}))]);
  parts.push(["\0other", "var(--faint)", pts.map((p, i) => Math.max(0, totals[i] - parts.reduce((a, x) => a + x[2][i], 0)))]);
  for (const [key, color, vs] of parts) {
    const over = under.map((u, i) => u + vs[i]);
    if (vs.some((v) => v > 0)) series(key, color, over, under);
    under = over;
  }
}

function drawLedTrend() {
  const l = ledger;
  if (!l || $("#ledDash").hidden) return;
  // the two switches
  const pill = (host, key, opts, cur, pick) => {
    host.replaceChildren();
    for (const [id, name] of opts) {
      const b = el("button", "opt" + (id === cur ? " on" : ""), t(name));
      b.onclick = () => { if (id !== cur) pick(id); };
      host.append(b);
    }
    slide(host, key);
  };
  pill($("#ledMetric"), "ledMetric", LED_TREND, ledMetric, (id) => { ledMetric = id; try { localStorage.setItem("magpie.ledMetric", id); } catch {} drawLedTrend(); });
  ledStyle($("#ledStyle"));
  const keyed = (l.callerKeys || []).length > 0;
  if (ledSplit === "callerKey" && !keyed) ledSplit = "model";
  pill($("#ledSplit"), "ledSplit", LED_SPLITS.filter(([id]) => id !== "callerKey" || keyed), ledSplit, (id) => { ledSplit = id; drawLedTrend(); });
  const chart = $("#ledChart"), rank = $("#ledRank");
  l._via = ledVia;
  chart.drawn = ledLine ? ledLines : null;
  drawLedColumns(chart, l, ledSplit, ledMetric, false, (day) => {
    ledDay = ledDay === day ? "" : day;
    ledLent.add("day");
    ledOffset = 0;
    loadLedger().catch((e) => status(e.message, "err"));
  });
  rank.chart = chart;
  if (!rank.rail) ledRail($("#ledRail"), rank);
  const picked = ledSplit === "provider" ? ledProvider : ledSplit === "agent" ? ledAgent : ledSplit === "callerKey" ? ledCallerKey
    : ledSplit === "modelAt" ? (ledProvider && ledModel ? ledProvider + "/" + ledModel : "") : ledModel;
  drawLedRank(rank, l, ledSplit, ledMetric, picked, (x) => {
    // a click lists only that one's requests; on the one listed, all again
    if (ledSplit === "modelAt") {
      // provider/model: both filters, the provider's id has no "/"
      const q = $("#ledQ"), cut = x.id.indexOf("/"), off = picked === x.id;
      ledProvider = off ? "" : x.id.slice(0, cut);
      ledModel = off ? "" : x.id.slice(cut + 1);
      ledQuery = ledModel; q.value = ledQuery;
      ledLent.add("provider").add("model");
    } else if (ledSplit === "provider") { ledProvider = ledProvider === x.id ? "" : x.id; ledLent.add("provider"); }
    else if (ledSplit === "agent") { ledAgent = ledAgent === x.id ? "" : x.id; ledLent.add("agent"); }
    else if (ledSplit === "callerKey") { ledCallerKey = ledCallerKey === x.id ? "" : x.id; ledLent.add("callerKey"); }
    else { const q = $("#ledQ"); ledModel = ledModel === x.id ? "" : x.id; ledQuery = ledModel; q.value = ledQuery; ledLent.add("model"); }
    ledOffset = 0;
    loadLedger().catch((e) => status(e.message, "err"));
  }, false);
}
// ---------- the heatmap (#1369) ----------
//
// The last 53 weeks a day each, Monday on top, as a calendar of
// contributions lays them out: each day as dark as it is busy among the
// others, by tokens, requests or cost. It is of the requests the filters
// above keep, whatever the period (the server's /api/usage/heatmap, read
// from the same index as the page), its days in the gateway's time zone. A
// narrow window scrolls it sideways inside its card, the newest week in
// sight; the pointer on a day says its date and what it had.
let ledHeat = null, ledHeatWant = "", ledHeatMetric = "tokens";
try {
  const m = localStorage.getItem("magpie.ledHeatMetric");
  if (["tokens", "calls", "cost"].includes(m)) ledHeatMetric = m;
} catch {}
const LED_HEAT = [["tokens", "Tokens"], ["calls", "Requests"], ["cost", "Cost"]];
function ledHeatParams() {
  const q = new URLSearchParams(ledParams());
  q.delete("period");
  q.delete("day");
  return q.toString();
}
async function loadLedHeat() {
  const want = ledHeatParams();
  ledHeatWant = want;
  const h = await ledRead("heat", "usage/heatmap?", want).catch((e) => { if (ledAborted(e)) return ledAborted; throw e; });
  if (h === ledAborted) return;
  if (want !== ledHeatWant) return; // another filter was picked meanwhile
  if (ledHeat && ledHeat.want === want && JSON.stringify(ledHeat.data) === JSON.stringify(h)) return;
  ledHeat = { want, data: h };
  if (view === "usage" && usageTab === "requests") drawLedHeat();
}
const ledHeatDate = (s) => { const [y, m, d] = String(s).split("-").map(Number); return new Date(y, m - 1, d); };
function ledHeatTip(x) {
  const loc = intlLang();
  const tip = el("div");
  tip.append(el("b", "", x.day.toLocaleDateString(loc, { year: "numeric", month: "short", day: "numeric", weekday: "short" })));
  if (!x.calls) {
    tip.append(el("span", "", t("No requests")));
    return tip;
  }
  const parts = [t("{n} tokens", { n: fmtN(x.tokens) }), t(x.calls === 1 ? "{n} request" : "{n} requests", { n: ledNum(x.calls) })];
  const c = fmtCost(x);
  if (c) parts.push("≈" + c);
  const order = { tokens: 0, calls: 1, cost: 2 }[ledHeatMetric];
  if (order && parts[order]) parts.unshift(...parts.splice(order, 1)); // the metric shown first
  tip.append(el("span", "", parts.join(" · ")));
  return tip;
}
function drawLedHeat() {
  const box = $("#ledHeat"), h = ledHeat?.data;
  const at = new Map((h?.days || []).map((d) => [d.date, d]));
  box.hidden = !h?.from || !h?.to || ![...at.values()].some((d) => d.calls > 0);
  if (box.hidden) return;
  const first = ledHeatDate(h.from), last = ledHeatDate(h.to);
  const days = [];
  for (const d = new Date(first); d <= last; d.setDate(d.getDate() + 1)) {
    const x = at.get(sessISO(d)) || { calls: 0, tokens: 0, cost: 0 };
    days.push({ ...x, day: new Date(d) });
  }
  const value = (x) => ledHeatMetric === "cost" ? x.cost : ledHeatMetric === "calls" ? x.calls : x.tokens;
  const lv = sessLevels(days.map(value));
  const seg = $("#ledHeatMetric");
  seg.replaceChildren();
  for (const [id, name] of LED_HEAT) {
    const b = el("button", "opt" + (id === ledHeatMetric ? " on" : ""), t(name));
    b.type = "button";
    b.onclick = () => {
      if (id === ledHeatMetric) return;
      ledHeatMetric = id;
      try { localStorage.setItem("magpie.ledHeatMetric", id); } catch {}
      drawLedHeat();
    };
    seg.append(b);
  }
  slide(seg, "ledHeatMetric");
  const scroll = $("#ledHeatScroll");
  // the same days in the same language keep their cells, coloured again, so
  // a refresh moves nothing and the scroll stays where the reader left it
  const shape = [h.from, h.to, locale].join("|");
  let grid = scroll.querySelector(".heat-grid");
  if (!grid || grid.dataset.shape !== shape) {
    grid = el("div", "heat-grid");
    grid.dataset.shape = shape;
    grid.setAttribute("role", "img");
    const names = sessWeekdays();
    // every row has its place at the edge, named every other day
    for (let i = 0; i < 7; i++) {
      const l = el("span", "wd", i % 2 ? "" : names[i]);
      l.style.gridArea = `${i + 2} / 1`;
      grid.append(l);
    }
    const loc = intlLang();
    const weeks = Math.ceil(days.length / 7), labels = [];
    let month = -1;
    days.forEach((x, i) => {
      const w = Math.floor(i / 7), wd = i % 7;
      if (wd === 0 && x.day.getMonth() !== month) {
        month = x.day.getMonth();
        // a month mostly gone in the first week is left unnamed, so as not
        // to crowd out the next one's name, and so is one begun in the last
        // week, with no room for its name
        if ((!labels.length || w - labels.at(-1).w >= 3) && !(w === 0 && x.day.getDate() > 14) && w < weeks - 1) {
          const m = el("span", "mo", x.day.toLocaleDateString(loc, { month: "short" }));
          labels.push({ m, w });
          grid.append(m);
        }
      }
      const c = el("i");
      c.dataset.date = sessISO(x.day);
      c.style.gridArea = `${wd + 2} / ${w + 2}`;
      grid.append(c);
    });
    // a month's name spans its weeks up to the next name, cut there, so a
    // long one never widens the grid past its last week
    labels.forEach(({ m, w }, i) => { m.style.gridArea = `1 / ${w + 2} / 2 / ${(labels[i + 1]?.w ?? weeks) + 2}`; });
    grid.onpointerover = (e) => { if (e.target.dataset?.date) ledHeatShow(e.target); };
    grid.onpointerleave = () => { $("#ledHeatTip").hidden = true; };
    scroll.replaceChildren(grid);
    if (!scroll.onscroll) {
      // the newest week in sight, by the card's own scroll, never the page's:
      // kept there as the card is laid out or resized, until the reader
      // scrolls it back, and again once they scroll to the end
      scroll.onscroll = () => {
        $("#ledHeatTip").hidden = true;
        // its own scroll to the end, seen after the card narrowed, is not the reader's
        if (scroll.clientWidth && scroll.scrollLeft !== ledHeatSetAt) ledHeatAtEnd = scroll.scrollLeft >= scroll.scrollWidth - scroll.clientWidth - 2;
      };
    }
    ledHeatSized.disconnect();
    ledHeatSized.observe(scroll);
    ledHeatSized.observe(grid);
    ledHeatKeepEnd();
  }
  grid.setAttribute("aria-label", t("Usage heatmap"));
  const cells = grid.querySelectorAll("i");
  days.forEach((x, i) => {
    const c = cells[i];
    c.className = "l" + lv(value(x));
    c.day = x;
  });
  const legend = box.querySelector(".heat-foot");
  legend.replaceChildren(sessLegend());
  const tip = $("#ledHeatTip");
  if (!tip.hidden && tip.cell?.isConnected) ledHeatShow(tip.cell);
  else tip.hidden = true;
}
let ledHeatAtEnd = true, ledHeatSetAt = -1;
const ledHeatSized = new ResizeObserver(() => ledHeatKeepEnd());
function ledHeatKeepEnd() {
  const scroll = $("#ledHeatScroll");
  if (!ledHeatAtEnd || !scroll.clientWidth || scroll.scrollWidth <= scroll.clientWidth) return;
  scroll.scrollLeft = scroll.scrollWidth;
  ledHeatSetAt = scroll.scrollLeft;
}
// the tip over a day, above it, kept inside the card
function ledHeatShow(cell) {
  const box = $("#ledHeat"), tip = $("#ledHeatTip");
  if (!cell.day) return;
  tip.replaceChildren(...ledHeatTip(cell.day).children); // the date over the figures
  tip.cell = cell;
  tip.hidden = false;
  const b = box.getBoundingClientRect(), c = cell.getBoundingClientRect();
  const w = tip.offsetWidth, hgt = tip.offsetHeight;
  const left = Math.max(6, Math.min(b.width - w - 6, c.left - b.left + c.width / 2 - w / 2));
  let top = c.top - b.top - hgt - 6;
  if (top < 4) top = c.bottom - b.top + 6;
  tip.style.left = left + "px";
  tip.style.top = top + "px";
}
// the table's scrollbar, kept in view at the window's foot (#799): as wide
// as the table can go sideways, and moving it as the table moves it
// Grouped, each opened group's table scrolls in its own box: the bar follows
// the one at the window's foot, or the lowest one in view.
let ledHTarget = null;
function ledHScrollTarget() {
  const wrap = $("#ledWrap");
  if (wrap.querySelector(":scope > table")) return wrap.scrollWidth > wrap.clientWidth + 1 ? wrap : null;
  const wide = [...wrap.querySelectorAll(".led-grp > .led-gbody")].filter((b) => b.querySelector(":scope > table") && b.scrollWidth > b.clientWidth + 1);
  if (!wide.length) return null;
  const foot = wrap.closest(".view")?.getBoundingClientRect().bottom ?? innerHeight;
  const seen = wide.filter((b) => { const r = b.getBoundingClientRect(); return r.bottom > 0 && r.top < foot; });
  return seen.find((b) => { const r = b.getBoundingClientRect(); return r.top < foot && r.bottom >= foot; }) || seen.at(-1) || null;
}
function ledHScroll() {
  const bar = $("#ledHScroll"), wrap = ledHTarget = ledHScrollTarget();
  bar.hidden = !wrap;
  if (!wrap) return;
  bar.firstElementChild.style.width = wrap.scrollWidth - wrap.clientWidth + bar.clientWidth + "px";
  bar.scrollLeft = wrap.scrollLeft;
  // a sticky box keeps clear of its scroller's padding, so at bottom 0 it
  // stood the view's bottom padding above the window's foot, the table
  // showing through the strip under it: it goes down over that padding
  const view = bar.closest(".view");
  const pad = view ? parseFloat(getComputedStyle(view).paddingBottom) || 0 : 0;
  bar.style.bottom = -pad + "px";
}
// a group's box doesn't pass its scroll up, so the wrap hears it on the way down
$("#ledWrap").addEventListener("scroll", (e) => { const bar = $("#ledHScroll"); if (e.target === ledHTarget && bar.scrollLeft !== ledHTarget.scrollLeft) bar.scrollLeft = ledHTarget.scrollLeft; }, { passive: true, capture: true });
$("#ledHScroll").addEventListener("scroll", () => { const w = ledHTarget, x = $("#ledHScroll").scrollLeft; if (w?.isConnected && w.scrollLeft !== x) w.scrollLeft = x; }, { passive: true });
// grouped, scrolling the page down brings another group's table to the foot
let ledHFrame = 0;
document.addEventListener("scroll", (e) => {
  if (ledHFrame || !e.target?.classList?.contains("view") || !ledGrouping() || !e.target.contains($("#ledWrap"))) return;
  ledHFrame = requestAnimationFrame(() => { ledHFrame = 0; ledHScroll(); });
}, { passive: true, capture: true });
// a window that changes size redraws the chart at its new width
// a new width fits the table again, on the next frame, and so do the
// details' width (--ledw) and the scrollbar: each changes the table's or the
// wrap's height, which this would be told of in its own call, and WebKit
// reports that as a ResizeObserver loop (number-units' page error)
let ledFitW = 0, ledFitFrame = 0;
new ResizeObserver(() => {
  if (ledFitFrame) return;
  ledFitFrame = requestAnimationFrame(() => {
    ledFitFrame = 0;
    const wrap = $("#ledWrap");
    // out of sight it has no width: what was fit stays, so the page shown
    // again at the width it had fits nothing again (#4064: each fit of a
    // hundred rows restyles them twice and lays them out)
    if (!wrap.clientWidth) return;
    wrap.style.setProperty("--ledw", wrap.clientWidth + "px");
    if (wrap.clientWidth !== ledFitW) { ledFitW = wrap.clientWidth; ledFit(); }
    ledHScroll();
  });
}).observe($("#ledWrap"));
// a table that grows past the window when its width didn't change (a font
// arriving, a redraw while out of sight) leaves its columns out then too;
// and its scrollbar goes once a table left without them has come to fit,
// rather than staying under a table with nothing to scroll
let ledGrowFrame = 0;
const ledGrow = new ResizeObserver(() => {
  if (ledGrowFrame) return;
  ledGrowFrame = requestAnimationFrame(() => {
    ledGrowFrame = 0;
    const wrap = $("#ledWrap"), table = wrap.querySelector("table.led");
    if (table && !table.classList.contains("tighter") && wrap.clientWidth && wrap.scrollWidth > wrap.clientWidth + 1) ledFit();
    ledHScroll();
  });
});
new ResizeObserver(() => {
  if (!ledger || usageTab !== "requests" || view !== "usage" || $("#ledDash").hidden) return;
  drawLedColumns($("#ledChart"), ledger, ledSplit, ledMetric, false);
  ledRankEdges($("#ledRank"));
}).observe($("#ledChart"));

// the third: a column a narrow window leaves out, its value in the row's
// details (#860), 2 for one left out only when that isn't enough; the
// fourth, the header's tooltip
const LED_COLS = [
  ["Time"], ["Agent"], ["Model"], ["Provider · account"], ["Effort", "", true],
  ["In", "n"], ["Out", "n"], ["Cache write", "n", true], ["Cache read", "n", true], ["Cost", "n"], ["TTFT", "n", 2, "Time to first token"], ["Duration", "n"], ["Speed", "n"], ["Status"],
];

// the tokens a reply was seen to write and the ms it took, as
// usage.DecodeOf and routing/client.js's decodeOf tell them: one that reasoned
// counts its answer from its first text, its reasoning written before
// the stream showed any (tony on Discord); null when it tells no speed.
// A reply held back and let go in a burst at its end tells none (John on
// Discord): its content came in under a quarter of its window (flow_ms),
// or its answer at over 20 times the pace its reasoning came before it
const ledDecode = (r) => {
  if (ledFailed_(r) || r.reasoning_hidden && !(r.first_text_ms > 0) || !(r.ttft_ms > 0)) return null;
  const think = r.reasoning > 0, visible = think && !(r.first_text_ms > 0) && r.first_reasoning_ms >= r.ttft_ms && r.flow_ms > 0 && r.reasoning <= r.out;
  const n = think && !visible ? r.out - r.reasoning : r.out, from = visible ? r.first_reasoning_ms : think ? r.first_text_ms : r.ttft_ms;
  const w = r.ms - from;
  if (!(n > 0 && from > 0 && w >= 100 && n * 1000 <= 10000 * w)) return null;
  if (r.flow_ms > 0 && r.flow_ms * 4 < w) return null;
  if (think && r.first_text_ms > 0 && n * (r.first_text_ms - r.ttft_ms) > 20 * r.reasoning * w) return null;
  if (ledCodexTurn(r) && (w < LED_CODEX_WINDOW_MS || n < LED_CODEX_BODY)) return null;
  return { n, w };
};
// a Codex turn of one call read from its session file, its first token
// known: its window after the first token can be one network push, not the
// writing (Fallmonkey on Discord: a first token at 6.8 s, the rest 0.2 s
// later), so it tells a speed only over a second or more and 100 tokens or
// more (usage.CodexWindowMs, CodexBodyTokens); else ledFloor_ tells the
// least it wrote at over the whole turn
const LED_CODEX_WINDOW_MS = 1000, LED_CODEX_BODY = 100;
const ledCodexTurn = (r) => r.source === "log" && r.agent === "codex" && r.ttft_ms > 0;
// how fast a reply wrote, in tokens a second: 0 when it can't tell
const ledRowSpeed = (r) => { const d = ledDecode(r); return d ? d.n / (d.w / 1000) : 0; };
// the least a reply read from a session file wrote at, in tokens a second:
// the file has no first token, only when the line that asked for it and its
// last line were written (Claude Code's are each block's end), so its tokens
// over that whole time, the wait for the first one in it, are a floor the
// speed after the first token can't be under. Against Claude Code's own
// stream it read 2–5% under for a reply of 1,400 tokens or more, 11–33% for
// a shorter one or one asked with a tool's result, so only a reply of 1,000
// or more is told. 0 when it tells none, and a call magpie timed tells its
// own (ledDecode). Only the row's: the period's speed counts timed calls
// and session files' floors (usage.Row.Floor), not a gateway row's below.
// Claude Code's, Claude Desktop's and Codex's files only (usage.FloorAgents):
// a call's time is from what asked for it, never from inside it. OpenCode's
// isn't checked against real sessions, and tells none.
// A Codex turn of one call that reasoned has its first token but not its
// first text (Fallmonkey on Discord): its answer, its output less the
// reasoning, all came after the first token, so the answer over the time
// after it is a floor of the answer's speed, when that time is a second or
// more and the answer 100 tokens or more, as a measured one is. A Codex turn
// of one call that tells neither tells its output over the whole turn, the
// wait in it, by the same 1,000-token rule as any whole-time floor (Fallmonkey
// on Discord: 11 tokens in 2.75 s read ≥4 tok/s).
// A gateway call that tells no speed of its own (夜松云 on Discord: the
// Requests tab's speed was blank for some rows) has the same two floors, as
// its time is from when it came to its last token: one that reasoned with no
// first text recorded (a tool call after hidden reasoning), its answer after
// the first token, unless its content came in a burst; else one not streamed,
// or not timed, its output over its whole time, by the 1,000-token rule.
// ledFloor_ says the tokens, the ms, and which it is (answer, turn, gateway).
const LED_FLOOR_AGENTS = new Set(["claude", "claude-desktop", "codex"]);
const ledWhole_ = (r) => r.out >= 1000 && r.ms >= 1000 && r.out * 1000 <= 10000 * r.ms;
const ledFloor_ = (r) => {
  if (ledFailed_(r) || ledRowSpeed(r)) return null;
  if (r.source !== "log") {
    const n = r.out - (r.reasoning || 0), w = r.ms - r.ttft_ms;
    if (r.ttft_ms > 0 && r.reasoning > 0 && !(r.first_text_ms > 0) && n >= LED_CODEX_BODY && w >= LED_CODEX_WINDOW_MS && n * 1000 <= 10000 * w && !(r.flow_ms > 0 && r.flow_ms * 4 < w)) return { n, w, answer: true, gateway: true };
    return ledWhole_(r) ? { n: r.out, w: r.ms, gateway: true } : null;
  }
  if (!LED_FLOOR_AGENTS.has(r.agent)) return null;
  if (ledCodexTurn(r)) {
    const n = r.out - (r.reasoning || 0), w = r.ms - r.ttft_ms;
    if (r.reasoning > 0 && n >= LED_CODEX_BODY && w >= LED_CODEX_WINDOW_MS && n * 1000 <= 10000 * w) return { n, w, answer: true };
    return ledWhole_(r) ? { n: r.out, w: r.ms, turn: true } : null;
  }
  return ledWhole_(r) ? { n: r.out, w: r.ms } : null;
};
// why a row tells no speed of its own, in words for its tooltip, so a dash
// is never left unexplained: ledDecode's reasons, in its order
const ledNoSpeed_ = (r) => {
  if (ledFailed_(r)) return t("A failed request tells no speed");
  if (!(r.ms > 0)) return t("No duration was recorded to time a speed from");
  if (!(r.out > 0)) return t("No output tokens to time a speed from");
  if (!(r.ttft_ms > 0)) return r.source === "log" ? t("The session file has no first token to time a speed from") : t("Not streamed: no first token to time a speed from");
  const think = r.reasoning > 0, visible = think && !(r.first_text_ms > 0) && r.first_reasoning_ms >= r.ttft_ms && r.flow_ms > 0 && r.reasoning <= r.out;
  const n = think && !visible ? r.out - r.reasoning : r.out;
  if (!(n > 0)) return t("All its output was reasoning: no answer after it to time a speed from");
  const from = visible ? r.first_reasoning_ms : think && r.first_text_ms > 0 ? r.first_text_ms : r.ttft_ms, w = r.ms - from;
  const little = t("Too little came after the first token to time a speed by: {n} tokens in {ms}", { n: ledNum(n), ms: ledTook(Math.max(0, w)) });
  if (w < 100) return little;
  if (n * 1000 > 10000 * w || r.flow_ms > 0 && r.flow_ms * 4 < w || think && r.first_text_ms > 0 && n * (r.first_text_ms - r.ttft_ms) > 20 * r.reasoning * w) return t("It came in one burst at its end, not as it was written, so how fast it was written isn't seen");
  return little;
};
const ledFloorSpeed = (r) => { const f = ledFloor_(r); return f ? f.n / (f.w / 1000) : 0; };

// the table as wide as the window, when leaving out what the row's details
// say anyway makes it so: else it scrolls sideways (#799)
// quiet: a refresh, which starts from the fit it had at this width rather
// than trying each looser one again: each try lays the whole table out
const LED_TIERS = ["tight", "tight2", "tighter"];
let ledTier = 0, ledTierW = 0;
function ledFit(quiet) {
  const wrap = $("#ledWrap"), table = wrap.querySelector("table.led");
  let hint = $("#ledTight");
  if (!table) { if (hint) hint.hidden = true; return; }
  let n = quiet && wrap.clientWidth === ledTierW ? ledTier : 0;
  // (a class already so is left: setting it again is a layout again)
  const set = () => wrap.querySelectorAll("table.led").forEach((tb) => LED_TIERS.forEach((c, i) => tb.classList.toggle(c, i < n)));
  set();
  // still too wide (#860: a Windows window at 175%, its wider fonts): the
  // price reference line goes too, in the cost's tooltip and the details
  // as well, and names are cut shorter, whole in their tooltips
  // still too wide: the first token's column goes (#2522), and only
  // then what follows
  while (n < LED_TIERS.length && wrap.scrollWidth > wrap.clientWidth + 1) { n++; set(); }
  ledTier = n;
  ledTierW = wrap.clientWidth;
  const tight = n > 0;
  if (!hint) {
    hint = el("span", "led-tight");
    hint.id = "ledTight";
    $("#ledSum").after(hint);
  }
  hint.textContent = hint.title = table.classList.contains("tight2") ? t("Sent, Effort, the first token and the cache are in each row's details") : t("Sent, Effort and the cache are in each row's details");
  hint.hidden = !tight;
}

// ledProviderMore is the menu beside the Provider filter while a deleted
// provider is picked in it (CyberCaius on Discord): its requests merged
// into a provider there is now, or shown by a name of the reader's. With
// a provider picked that has deleted ones merged in, it parts each again.
// Nothing in the log is rewritten (POST /api/usage/deleted), and a merged
// request costs what it did.
function ledProviderMore(p) {
  const b = $("#ledProviderMore");
  const merged = p?.merged || [];
  b.hidden = !p || (!p.deleted && !merged.length);
  if (b.hidden) return;
  b.replaceChildren(svg(DOTS, 14, 2));
  const tip = t(p.deleted ? "Merge or rename this deleted provider" : "Providers merged into this one");
  b.title = tip;
  b.setAttribute("aria-label", tip);
  const reload = () => { ledOffset = 0; return loadLedger(); };
  const send = (body) => api("usage/deleted", Object.assign({ id: p.id }, body));
  b.onclick = (e) => {
    e.stopPropagation();
    if (b.classList.contains("open")) return closeProtoMenu();
    if (!p.deleted) {
      openProtoMenu(b, merged.map((m) => ({ v: m.id, name: t("Separate {name}", { name: m.name }), literalName: true, note: "List its requests on their own again" })), "", async (id) => {
        const m = merged.find((x) => x.id === id);
        try {
          await api("usage/deleted", { id, into: "" });
          ledProvider = id;
          ledOwn("provider");
          await reload();
          status(t("{name}'s requests are listed on their own again", { name: m.name }));
        } catch (err) { status(err.message, "err"); }
      }, "Merged providers", "sess-menu", "right");
      return;
    }
    openProtoMenu(b, [
      { v: "merge", name: "Merge into…", note: "List its requests under a provider you have" },
      { v: "rename", name: "Rename…", note: "The name this page shows it by" },
    ], "", (v) => (v === "merge" ? mergeInto() : renameDeleted()), "Deleted provider", "sess-menu", "right");
  };
  // a provider there is now, picked from a menu of them
  const mergeInto = async () => {
    let into;
    try { into = await api("usage/deleted/into"); } catch (err) { return status(err.message, "err"); }
    const opts = into.map((x) => ({ v: x.id, name: x.name, literalName: true, note: x.name === x.id ? "" : x.id }));
    if (!opts.length) return status(t("No provider to merge into"), "err");
    openProtoMenu(b, opts, "", async (id) => {
      const to = opts.find((o) => o.v === id);
      try {
        await send({ into: id });
        ledProvider = id;
        ledOwn("provider");
        await reload();
        status(t("{from}'s requests are listed under {to} now", { from: p.name, to: to.name }));
      } catch (err) { status(err.message, "err"); }
    }, "Merge into", "sess-menu", "right", false, opts.length > 8 ? "Search providers…" : "");
  };
  // the filter's own button takes the name, as a key's row does
  const renameDeleted = () => {
    const pick = $("#ledProvider");
    const i = input(p.name, t("Name"));
    i.className = "rename-in led-rename";
    i.setAttribute("aria-label", t("Rename"));
    let over = false;
    const done = async (save) => {
      if (over) return;
      over = true;
      i.remove();
      pick.hidden = false;
      b.hidden = false;
      if (!save || i.value.trim() === p.name) return;
      try {
        await send({ name: i.value });
        await reload();
      } catch (err) { status(err.message, "err"); }
    };
    i.onkeydown = (e) => { e.stopPropagation(); if (e.key === "Enter") done(true); else if (e.key === "Escape") done(false); };
    i.onblur = () => done(true);
    pick.hidden = true;
    b.hidden = true;
    pick.after(i);
    i.focus();
    i.select();
  };
}

const ledOptCls = (opt) => opt === 2 ? " lc-opt2" : opt ? " lc-opt" : "";
// a request's row: its cells, and its details opened and closed by a click
function ledRowEl(r, key) {
  const bad = ledFailed_(r);
  const tr = el("tr", "led-row" + (bad ? " bad" : "") + (ledOpen.has(key) ? " open" : ""));
  tr.tabIndex = 0;
  tr.setAttribute("aria-expanded", ledOpen.has(key) ? "true" : "false");
  const td = (child, cls, title) => {
    const c = el("td", (cls || "") + ledOptCls(LED_COLS[tr.childElementCount]?.[2]));
    if (typeof child === "string") c.textContent = child; else c.append(child);
    if (title) c.title = title;
    tr.append(c);
    return c;
  };
  const routed = r.route_id && !featuresOff.has("routing"); // the Routing page there to open it on
  const when = routed ? el("button", "text led-route-link", ledTime(r.t)) : ledTime(r.t);
  if (routed) {
    when.title = t("View routing");
    // the link opens the route, not the row's details as well
    when.onclick = (e) => { e.stopPropagation(); window.openRoute(r.route_id, r.t).catch((err) => status(err.message, "err")); };
  }
  td(when, "when", new Date(r.t).toLocaleString(intlLang()));
  const who = el("span", "who");
  // an agent on another computer, whose magpie passed the request on
  const name = r.agentName || r.agent;
  // one made on another computer, whose usage sync brought (#542)
  const at = r.computerName ? t("{agent} · on {computer}", { agent: name, computer: r.computerName }) : name;
  // callerLine: agent + gateway key's name in a span of its own (own-name),
  // so Hide accounts doesn't hide a key name matching an account
  const callerKeyText = r.callerKeyLabel || r.callerKeyName;
  const callerSpan = el("span", "", r.via ? t("{agent} · via {host}", { agent: at, host: r.via }) : at);
  if (callerKeyText) callerSpan.append(callerSpan.textContent ? " · " : "", el("span", "own-name", callerKeyText));
  who.append(icon(r.icon || "generic"), callerSpan);
  // a request magpie made by itself, apart from the agents' own (#1839);
  // one that tested the provider (the editor's Test, Detect APIs, a model
  // list) is counted nowhere, and says so (neiko on Discord)
  const probe = r.source === "probe";
  // an agent's call to a tool of magpie's MCP servers (ferock on Discord)
  const mcp = r.source === "mcp";
  // magpie's ask of a search API, for a search an agent's model made (cybercaius on Discord)
  const search = r.source === "search";
  if (r.agent === "magpie") {
    const own = ownBadge();
    if (probe) own.title = probeWhy();
    who.append(own);
  }
  td(who, "", [r.kind, r.session && t("session {id}", { id: r.session })].filter(Boolean).join(" · "));
  td(ledModelCell(r), "model");
  const local = r.source === "log";
  // A session file names the provider it was set up to call, which is
  // where a call that went straight to a vendor went: nothing stood
  // between the agent and it. It is the file's own record and not a route
  // magpie saw, so the id the file carries is shown as it is — never
  // resolved to a provider's name, which would promote an unknown request
  // to an official provider — and the row keeps saying it is a local
  // session. A row whose file names none says only that.
  const where = local ? (r.session_account || r.session_provider || t("Local session"))
    : mcp ? [r.providerName && t(r.providerName), r.host].filter(Boolean).join(" · ") || "—"
    : search ? [r.providerName && t(r.providerName), r.host, r.providerKeyName].filter(Boolean).join(" · ") || "—"
    : t(r.providerName) + (r.host ? " · " + r.host : "");
  const wc = td(el("div", "where-name", where), "where", where);
  const badges = el("div", "source-badges");
  if (local && r.session_account && r.session_official_login) {
    const badge = el("span", "src official", t("OFFICIAL"));
    badge.title = t("Official login confirmed for this account by local login metadata. This does not establish the route or authentication used for this request.");
    badges.append(badge);
  }
  let access = "";
  if (!local && r.access === "subscription") access = "Subscription";
  else if (!local && r.access === "api") access = "API";
  if (access) {
    const badge = el("span", "src access access-" + r.access, t(access));
    badge.title = t(access);
    badges.append(badge);
  }
  const proto = ledProtoBadge(r);
  if (proto) badges.append(proto);
  // the badge says where the row came from, beside a name that is not
  // that: a row whose name already says it has nothing to add
  if (local && (r.session_account || r.session_provider)) {
    const k = el("span", "src local", t("Local session"));
    k.title = r.session_provider
      ? t("Read from the agent's session file, which names the provider it was set up to call. The name shown is that record, not a route magpie saw.")
      : t("Read from the agent's session file. The account is shown only when local metadata identifies it; no service provider is inferred.");
    badges.append(k);
  }
  // a call an app reported itself (#1874): it went straight to its vendor
  if (r.source === "reported") {
    const k = el("span", "src reported", t("Reported"));
    k.title = t("Reported by the app that made it, through POST /v1/magpie/usage/requests: the call went straight to its vendor, not through magpie.");
    badges.append(k);
  }
  if (probe) {
    const k = el("span", "src probe", window.kindName ? window.kindName(r.kind) : r.kind);
    k.title = probeWhy();
    badges.append(k);
  }
  if (mcp) {
    const k = el("span", "src mcp", "MCP");
    k.title = t("{agent} called the tool {tool} of magpie's MCP server {server}. Its arguments are not kept, and it is not counted in any total: the model requests it made are rows of their own.", { agent: name, tool: r.req || "—", server: r.host || "magpie" });
    badges.append(k);
  }
  if (search) {
    // a search API's, or a plan's own search service's (r.provider)
    const k = el("span", "src search", t(r.provider ? "Web search" : "Search API"));
    k.title = t("magpie asked {api} to search the web for {agent}. The query is not kept, and it is not counted in any total.", { api: r.req || "—", agent: name });
    badges.append(k);
  }
  if (badges.childElementCount) wc.append(badges);
  td(r.effort || "—", r.effort ? "" : "faint");
  td(ledNum(r.in), "n");
  td(ledNum(r.out), "n", r.reasoning ? t("{n} reasoning, inside output", { n: ledNum(r.reasoning) }) : "");
  // a vendor that counts no cache wrote and read none we know of, not 0 (#3464)
  if (r.cache_unknown) for (let i = 0; i < 2; i++) td("—", "n faint", t("The vendor doesn't count the cache"));
  else {
    td(ledNum(r.cache_write), "n" + (r.cache_write ? "" : " faint"), cacheTTLs(r, ledNum).replace(/^ · /, ""));
    td(ledNum(r.cache_read), "n" + (r.cache_read ? "" : " faint"));
  }
  const cost = td(r.priced ? "≈" + fmtCost({ cost: r.cost, unpriced: 0 }) : "—", "n cost" + (r.priced ? "" : " faint"), r.priced ? (r.pricing_model ? t("API price reference") + ": " + r.pricing_model : "") : t("No known price for this model"));
  if (r.priced && r.pricing_model) {
    const reference = el("div", "price-reference", t("Price reference: {model}", { model: r.pricing_model }));
    reference.title = t("Model used for the API price estimate; this is not an observed model forwarding event.");
    cost.append(reference);
  }
  // a session file has the times of its lines: a call took about from the line that
  // asked for it to its last; some have none, and are dashes, not 0 ms
  const timed = r.source === "log";
  const untimed = !Number.isFinite(r.ms) || r.ms <= 0;
  // the wait for its first token, in a column of its own to compare down
  // the list: the duration holds it and the writing after it (#2522).
  // One not streamed, or that failed before any, has none
  td(r.ttft_ms > 0 ? (timed ? "≈" : "") + ledTook(r.ttft_ms) : "—", "n ttft" + (r.ttft_ms > 0 ? "" : " faint"),
    r.ttft_ms > 0 ? [t("{n} ms", { n: ledNum(r.ttft_ms) }), timed ? t("About: told from the session file's times, a little more or less than it took") : ""].filter(Boolean).join(" · ") : "");
  const durationBand = untimed ? "" : r.ms <= 10000 ? "fast" : r.ms <= 30000 ? "slow" : "long";
  td(untimed ? "—" : (timed ? "≈" : "") + ledTook(r.ms), "n duration " + (untimed ? "faint" : "duration-" + durationBand),
    [!untimed ? t("{n} ms", { n: ledNum(r.ms) }) : "", !untimed ? t("Duration colors: ≤10 s green · 10–30 s amber · >30 s red") : "", timed && !untimed ? t("About: told from the session file's times, a little more or less than it took") : "", r.ttft_ms ? t("TTFT {ms}", { ms: ledTook(r.ttft_ms) }) : ""].filter(Boolean).join(" · "));
  // how fast it wrote once it began, as CC Switch's log has it (#860)
  const v = ledRowSpeed(r), floor = ledFloorSpeed(r), f = ledFloor_(r);
  const ttft = r.ttft_ms > 0 ? " · " + t("TTFT {ms}", { ms: ledTook(r.ttft_ms) }) : "";
  td(v ? t("{n} tok/s", { n: ledNum(Math.round(v)) }) : floor ? "≥" + t("{n} tok/s", { n: ledNum(Math.round(floor)) }) : "—", "n speed" + (v || floor ? "" : " faint"),
    v ? (r.reasoning > 0 && r.first_text_ms > 0 ? t("{n} answer tokens in {ms} after the first text, the {r} reasoning tokens before it left out", { n: ledNum(ledDecode(r).n), ms: ledTook(ledDecode(r).w), r: ledNum(r.reasoning) })
      : t("{n} output tokens in {ms} after the first", { n: ledNum(ledDecode(r).n), ms: ledTook(ledDecode(r).w) })) + ttft
      : floor && f.gateway && f.answer ? t("At least: {n} answer tokens in {ms} after the first token, the {r} reasoning tokens left out. No first text was recorded, so reasoning after the first token is counted too", { n: ledNum(f.n), ms: ledTook(f.w), r: ledNum(r.reasoning) }) + ttft
      : floor && f.gateway ? t("At least: {n} output tokens in {ms}, from the request to its last token, the wait for the first one counted too", { n: ledNum(r.out), ms: ledTook(r.ms) }) + ". " + ledNoSpeed_(r) + ttft
      : floor && f.answer ? t("At least: {n} answer tokens in {ms} after the first token, the {r} reasoning tokens left out. The session file has no first text, so reasoning after the first token is counted too", { n: ledNum(f.n), ms: ledTook(f.w), r: ledNum(r.reasoning) }) + ttft
      : floor && f.turn ? t("At least: {n} output tokens in {ms}, the whole turn. What came after the first token ({after}) is too little to time a speed by: under a second or under 100 tokens, so the wait for it is counted too", { n: ledNum(r.out), ms: ledTook(r.ms), after: ledTook(r.ms - r.ttft_ms) }) + ttft
      : floor ? t("At least: {n} output tokens in {ms}, from the line that asked for it to its last. The session file has no first token, so the wait for it is counted too", { n: ledNum(r.out), ms: ledTook(r.ms) })
      : ledNoSpeed_(r));
  const st = el("span", "st");
  // a status when the gateway logged the call; a session file has none,
  // and says only whether it went well
  let word = r.status ? String(r.status) : r.source === "log" || mcp || search ? (bad ? r.err_type || t("Failed") : t("Succeeded")) : "—";
  if (r.status && bad && r.err_type) word += " · " + r.err_type;
  if (r.handed_on) word += " · " + t("handed on");
  else if (r.tries > 1) word += " · " + t("{n} tries", { n: r.tries });
  st.append(el("i", "dot"), document.createTextNode(word));
  td(st, "", [r.handed_on && t("This try failed and the request was handed on to the next: the request is counted by how it ended, not by this try"),
    bad ? (r.err || t("Failed: the agent was answered {status}", { status: r.status })) : ""].filter(Boolean).join("\n"));
  const toggle = () => {
    if (ledOpen.delete(key)) {
      tr.classList.remove("open");
      tr.setAttribute("aria-expanded", "false");
      tr.nextElementSibling?.classList.contains("led-detail") && tr.nextElementSibling.remove();
      if (ledBodiesGot.get(r.route_id)?.gone) ledBodiesGot.delete(r.route_id); // asked again when opened again
      return;
    }
    ledOpen.add(key);
    tr.classList.add("open");
    tr.setAttribute("aria-expanded", "true");
    tr.after(ledDetail(r, LED_COLS.length));
  };
  // a click that ends a text selection is the reader copying, not asking
  tr.onclick = () => { if (!String(getSelection() || "")) toggle(); };
  tr.onkeydown = (e) => { if (e.target === tr && (e.key === "Enter" || e.key === " ")) { e.preventDefault(); toggle(); } };
  return tr;
}

// a ledger table, its head of LED_COLS
function ledTableEl() {
  const table = el("table", "led");
  table.dataset.lang = intlLang();
  const head = el("tr");
  for (const [name, cls, opt, tip] of LED_COLS) {
    const th = el("th", (cls || "") + ledOptCls(opt), t(name));
    if (tip) th.title = t(tip);
    head.append(th);
  }
  table.append(el("thead"), el("tbody"));
  table.tHead.append(head);
  return table;
}

// The rows grouped by agent, model or session (usage.RowGroup): a header
// each, its figures those of the whole period, and its rows read a page at
// a time once it is opened. With only the mismatches picked, a group with
// none is left out, but a header still sums all of its group. A refresh
// fills the sections drawn where they are: an open group's rows stay shown
// till they are read again, so nothing flashes, jumps or lets go of a card.
const ledGroupOpen = new Set(); // grouping|id
// grouping|id → { want, g, rows, total, calls, swaps, count, seq, drawn }
const ledGroupGot = new Map();
const LED_GROUPS = [["", "No grouping"], ["agent", "Agents"], ["model", "Models asked for"], ["session", "Sessions"]];
// the filter a group's rows are read by: models group by the one asked for
const LED_GROUP_PARAM = { agent: "agent", model: "requested", session: "session" };
// the most rows one read gets (usage.QueryPage's bound)
const LED_READ_MOST = 500;
// a section's fill(l, g, whole): its header drawn anew, its rows kept
const ledGroupFill = new WeakMap();

function renderLedGroups(l, wrap) {
  const by = ledGrouping(), groups = l.groups || [];
  const focused = document.activeElement?.closest?.("#ledWrap .led-gh")?.dataset.id;
  let box = wrap.querySelector(":scope > .led-groups");
  if (!box || box.dataset.by !== by) {
    box = el("div", "led-groups");
    box.dataset.by = by;
    box.append(el("div", "led-legend"));
    wrap.replaceChildren(box);
  }
  const legend = box.querySelector(":scope > .led-legend");
  legend.replaceChildren(el("span", "", t(groups.length === 1 ? "{n} group listed" : "{n} groups listed", { n: ledNum(groups.length) })),
    el("span", "", t("Header figures are totals for the whole period; an opened group loads its rows a page at a time")));
  const count = l.groupCount || 0;
  if (count > groups.length) {
    // sessions come the latest first (usage.rowGroups.list), the rest the
    // most requests first
    if (by === "session") {
      const none = groups.some((g) => g.id === "none") ? 1 : 0;
      legend.append(el("span", "", t("Only the latest {n} of {m} sessions are listed", { n: ledNum(groups.length - none), m: ledNum(count - none) })));
      if (none) legend.append(el("span", "", t("Requests without a session ID are always listed")));
    } else legend.append(el("span", "", t("Only the {n} with the most requests of {m} are listed", { n: ledNum(groups.length), m: ledNum(count) })));
  }
  // each group's share of the requests: with only the mismatches picked,
  // of those the groups listed hold
  const held = groups.reduce((n, g) => n + (g.calls || 0), 0);
  const whole = ledMis ? held : Math.max(l.calls ?? l.total, held);
  const kept = new Map([...box.querySelectorAll(":scope > .led-grp")].map((s) => [s.dataset.id, s]));
  const nodes = [legend];
  for (const g of groups) {
    const id = by + "|" + g.id, sec = kept.get(id);
    kept.delete(id);
    if (sec) ledGroupFill.get(sec)(l, g, whole);
    nodes.push(sec || ledGroupEl(l, by, g, whole));
  }
  for (const s of kept.values()) s.remove();
  // the rows read of groups no longer listed, or of another grouping, go
  for (const k of ledGroupGot.keys()) if (!groups.some((g) => by + "|" + g.id === k)) ledGroupGot.delete(k);
  // moved only where the order changed, as the table's rows are
  nodes.forEach((n, i) => { if (box.children[i] !== n) box.insertBefore(n, box.children[i] || null); });
  while (box.children.length > nodes.length) box.lastElementChild.remove();
  if (focused && document.activeElement?.dataset?.id !== focused) wrap.querySelector(`.led-gh[data-id="${CSS.escape(focused)}"]`)?.focus();
}

const ledNames = (ids, list, cut = 2) => {
  const names = (ids || []).map((id) => { const x = list?.find((a) => a.id === id); return x ? t(x.name) : id; });
  return names.slice(0, cut).join(", ") + (names.length > cut ? " +" + (names.length - cut) : "");
};

function ledGroupEl(l, by, g, whole) {
  const id = by + "|" + g.id;
  const box = el("section", "led-grp");
  box.dataset.id = id;
  const head = el("button", "led-gh");
  head.type = "button";
  head.dataset.id = id;
  const arrow = el("span", "led-arrow");
  arrow.setAttribute("aria-hidden", "true");
  let cur = g;
  const set = (open) => {
    box.classList.toggle("open", open);
    head.setAttribute("aria-expanded", open ? "true" : "false");
    arrow.textContent = open ? "▾" : "▸";
  };
  head.onclick = () => {
    const open = !ledGroupOpen.has(id);
    if (open) ledGroupOpen.add(id); else ledGroupOpen.delete(id);
    set(open);
    if (open) ledGroupBody(by, cur, box);
    else {
      box.querySelector(".led-gbody")?.remove();
      ledGroupGot.delete(id);
    }
    ledHScroll();
  };
  box.append(head);
  const fill = (l, g, whole) => {
    cur = g;
    const title = el("b"), sub = el("small");
    if (by !== "session" && g.id === "none") {
      title.textContent = t(by === "agent" ? "Without an agent" : "Without a model");
      sub.textContent = t(by === "agent" ? "These requests named no agent" : "These requests named no model");
    } else if (by === "agent") {
      const a = l.agents?.find((x) => x.id === g.id);
      title.append(icon(a?.icon || "generic"), el("span", "", a?.name || g.id));
      sub.textContent = [ledNames(g.providers, l.providers), g.models?.length ? t(g.models.length === 1 ? "{n} model" : "{n} models", { n: g.models.length }) : ""].filter(Boolean).join(" · ");
    } else if (by === "model") {
      // the model asked for, as the rows' pills name it
      const name = g.name || g.id;
      const ic = el("span", "led-ic");
      ic.dataset.letter = ((name.includes("/") ? name.split("/")[0] : (l.providers?.find((p) => p.id === g.providers?.[0])?.name || name))[0] || "?").toUpperCase();
      title.append(ic, el("span", "", name));
      sub.textContent = [ledNames(g.providers, l.providers), g.agents?.length ? t(g.agents.length === 1 ? "by {n} agent" : "by {n} agents", { n: g.agents.length }) : ""].filter(Boolean).join(" · ");
    } else if (g.id === "none") {
      title.textContent = t("Without a session ID");
      sub.textContent = t("These requests carried no session ID and aren't counted as one conversation");
    } else {
      title.append(el("span", "", [ledNames(g.agents, l.agents, 1), g.id].filter(Boolean).join(" · ")));
      sub.textContent = ledTime(g.first) + (g.last !== g.first ? " – " + ledTime(g.last) : "");
    }
    title.title = title.textContent;
    sub.title = sub.textContent;
    const name = el("span", "led-gn");
    name.append(title, sub);
    const share = el("span", "led-share"), p = whole ? Math.min(1, (g.calls || 0) / whole) : 0;
    const percent = (100 * p).toFixed(1);
    const track = el("span", "led-share-track"), bar = el("i");
    bar.style.width = percent + "%";
    track.append(bar);
    track.setAttribute("aria-hidden", "true");
    share.append(el("small", "", t("Request share")), el("b", "led-share-value", percent + "%"), track);
    share.title = t(ledMis ? "{p}% of the requests in these groups" : "{p}% of all requests", { p: percent });
    const stat = (v, k, cls, tip) => {
      const s = el("span", "led-gs" + (cls ? " " + cls : ""));
      s.append(el("b", "", v), el("small", "", k));
      if (tip) s.title = tip;
      return s;
    };
    const speed = ledGroupSpeed(g);
    // the figures in one block, so a narrow head moves them under the name
    // together instead of leaving the last one alone on a line
    const stats = el("span", "led-gstats");
    stats.append(
      stat(ledNum(g.calls || 0), t("Requests")), stat(fmtN(g.input || 0), t("In")), stat(fmtN(g.output || 0), t("Out")),
      stat(fmtCost(g) || "—", t("Cost")), stat(ledNum(g.errors || 0), t("Failed"), g.errors ? "bad" : "zero"),
      stat(ledNum(g.swaps || 0), t("Model mismatches"), g.swaps ? "mis" : "zero"),
      stat(speed ? (speed.mainParts?.[0] || speed.main) : "—", t("Avg speed"), "speed", speed ? [speed.text, speed.title].filter(Boolean).join("\n") : ""));
    head.replaceChildren(arrow, name, share, stats);
    set(ledGroupOpen.has(id));
    if (ledGroupOpen.has(id)) ledGroupBody(by, g, box);
  };
  ledGroupFill.set(box, fill);
  fill(l, g, whole);
  return box;
}

// an opened group's rows: those read already, read again only when the
// filters or the group's own figures changed. A group read again keeps its
// rows shown till the new ones are in, and gets as many as were shown, in
// reads of LED_READ_MOST.
function ledGroupBody(by, g, box) {
  const id = by + "|" + g.id;
  let body = box.querySelector(":scope > .led-gbody");
  if (!body) {
    body = el("div", "led-gbody");
    box.append(body);
  }
  const want = ledParams({ [LED_GROUP_PARAM[by]]: g.id });
  let got = ledGroupGot.get(id);
  if (got?.want !== want) {
    got = { want, g, rows: [], total: 0, seq: 0 };
    ledGroupGot.set(id, got);
    body.replaceChildren(el("div", "led-none", t("Loading…")));
    ledGroupRead(by, box, got, 0, LED_PAGE, false);
    return;
  }
  got.g = g;
  if (got.calls !== undefined) ledGroupDraw(by, box, got);
  if (got.calls !== g.calls || got.swaps !== g.swaps || got.count !== g.rows) ledGroupRead(by, box, got, 0, Math.max(LED_PAGE, got.rows.length), false);
}

// reads n of got's rows from offset, in as many reads as that takes, and
// shows them once all are in: added to those shown, or in their place
function ledGroupRead(by, box, got, offset, n, add) {
  const id = by + "|" + got.g.id, seq = ++got.seq, g = got.g, rows = [];
  const next = (at) => ledRead("grp:" + id, "usage/requests?", ledParams({ [LED_GROUP_PARAM[by]]: g.id, offset: at, limit: Math.min(LED_READ_MOST, offset + n - at) })).then((page) => {
    if (ledGroupGot.get(id) !== got || got.seq !== seq) return;
    rows.push(...(page.rows || []));
    const total = page.total || 0, to = at + LED_READ_MOST;
    if (to < offset + n && to < total) return next(to);
    // a request that came in between two reads moves the rest down one:
    // the row read twice is shown once
    const seen = new Set();
    got.rows = (add ? got.rows.concat(rows) : rows).filter((r) => { const k = ledKey(r); return !seen.has(k) && seen.add(k); });
    got.total = total;
    if (!add) Object.assign(got, { calls: g.calls, swaps: g.swaps, count: g.rows });
    ledGroupDraw(by, box, got);
  }, (e) => {
    if (ledAborted(e)) return;
    const body = box.querySelector(":scope > .led-gbody");
    if (body?.isConnected && !got.rows.length) body.replaceChildren(el("div", "led-none", e.message));
    else status(e.message, "err");
  });
  next(offset);
}

// got's rows in the group's table, the ones that didn't change left where
// they are, as the table's are (renderLedger)
function ledGroupDraw(by, box, got) {
  const body = box.querySelector(":scope > .led-gbody");
  if (!body?.isConnected) return;
  const g = got.g;
  const old = body.querySelector(":scope > table.led");
  const table = old?.dataset.lang === intlLang() ? old : ledTableEl();
  const env = ledRowEnv(), drawn = new Map(), nodes = [];
  for (const r of got.rows) {
    const key = ledKey(r), open = ledOpen.has(key), sig = env + JSON.stringify(r);
    const had = table === old && got.drawn?.get(key);
    const tr = had && had.sig === sig ? had.tr : ledRowEl(r, key);
    tr.classList.toggle("open", open);
    tr.setAttribute("aria-expanded", open ? "true" : "false");
    drawn.set(key, { sig, tr });
    nodes.push(tr);
    if (open) nodes.push(ledDetail(r, LED_COLS.length));
  }
  got.drawn = drawn;
  const kept = new Map([...table.querySelectorAll("tr.led-detail")].map((d) => [d.dataset.key, [...d.querySelectorAll("pre")].map((p) => p.scrollTop)]));
  const rows = table.tBodies[0];
  nodes.forEach((n, i) => {
    const cur = rows.children[i];
    if (cur === n) return;
    if (cur?.classList.contains("led-detail") && n.classList.contains("led-detail") && cur.dataset.key === n.dataset.key) cur.replaceWith(n);
    else rows.insertBefore(n, cur || null);
  });
  while (rows.children.length > nodes.length) rows.lastElementChild.remove();
  for (const d of table.querySelectorAll("tr.led-detail")) d.querySelectorAll("pre").forEach((p, i) => { const y = kept.get(d.dataset.key)?.[i]; if (y && p.scrollTop !== y) p.scrollTop = y; });
  const foot = el("div", "led-gfoot");
  const n = got.total, m = got.rows.length;
  foot.append(el("span", "", ledMis ? t(n === 1 ? "{n} mismatch in this group, {m} shown" : "{n} mismatches in this group, {m} shown", { n: ledNum(n), m: ledNum(m) })
    : t(n === 1 ? "{n} request in this group, {m} shown" : "{n} requests in this group, {m} shown", { n: ledNum(n), m: ledNum(m) })));
  // the requests turned away and magpie's own probes are listed, and in
  // none of the header's figures (usage.RowGroup.Rows)
  const off = ledMis ? 0 : (g.rows || 0) - (g.calls || 0);
  if (off > 0) foot.append(el("span", "muted", t(off === 1 ? "{n} of them, turned away or a probe, isn't counted in the figures above" : "{n} of them, turned away or probes, aren't counted in the figures above", { n: ledNum(off) })));
  foot.append(el("span", "grow"));
  if (m < n) {
    const more = el("button", "led-more-rows", t("Load {n} more", { n: ledNum(Math.min(LED_PAGE, n - m)) }));
    more.type = "button";
    more.onclick = () => { more.disabled = true; ledGroupRead(by, box, got, m, LED_PAGE, true); };
    foot.append(more);
  }
  const only = el("button", "led-more-rows", t("Show only this group"));
  only.type = "button";
  only.onclick = () => ledOnlyGroup(by, got.g);
  foot.append(only);
  const was = body.querySelector(":scope > .led-gfoot");
  if (table === old && was) was.replaceWith(foot);
  else body.replaceChildren(table, foot);
  ledPopKeep(table);
  ledFit(true);
  ledHScroll();
}

// a group's own rows, ungrouped: its agent, model asked for or session the
// filter, and no grouping kept for the next visit either
function ledOnlyGroup(by, g) {
  if (by === "agent") { ledAgent = g.id; ledLent.add("agent"); }
  else if (by === "model") { ledRequested = g.id; ledReqName = g.name || g.id; ledLent.add("requested"); }
  else { ledSession = g.id; ledLent.add("session"); }
  ledGroup = "";
  try { localStorage.setItem("magpie.ledGroup", ""); } catch {}
  ledOffset = 0;
  loadLedger().catch((e) => status(e.message, "err"));
}

// the toolbar's grouping, the mismatches' switch and a session or model
// picked. The grouping is one more of the filter row's menus, beside the
// agent's and the model's: "Group by · Agents", or "No grouping" as its
// first line, the way a filter's "All agents" is. A route's one request is
// never grouped: the menu waits till the route is let go.
function ledGroupTools(l) {
  const btn = $("#ledGroup"), cur = ledGrouping();
  // a dimension a filter already keeps to one value is greyed, saying which
  const pinName = (by) => by === "agent" ? (l.agents.find((a) => a.id === ledAgent)?.name || ledAgent)
    : by === "model" ? (ledRequested === "none" ? t("Without a model") : ledReqName || ledRequested)
    : ledSession === "none" ? t("Without a session ID") : ledSession;
  const opts = LED_GROUPS.filter(([by]) => by).map(([v, name]) => {
    const pin = ledPinned(v);
    return { v, name: t(name), note: pin ? t("Already filtered to {name}", { name: pinName(v) }) : "", off: !!pin };
  });
  const label = (v) => v ? t("Group by") + " · " + (opts.find((o) => o.v === v)?.name || v) : t("No grouping");
  btn.hidden = false;
  btn.disabled = !!ledRoute;
  btn.classList.toggle("set", !!cur);
  btn.setAttribute("aria-haspopup", "menu");
  btn.setAttribute("aria-label", t("Group by"));
  btn.replaceChildren(el("span", "", label(cur)), svg(CHEV, 11, 1.6));
  btn.onclick = (e) => {
    e.stopPropagation();
    if (btn.classList.contains("open")) return closeProtoMenu();
    openSessCombo(btn, "No grouping", opts, cur, (by) => {
      if (by === ledGroup) return;
      btn.classList.toggle("set", !!by);
      btn.firstChild.textContent = label(by);
      ledGroup = by;
      try { localStorage.setItem("magpie.ledGroup", by); } catch {}
      ledOffset = 0;
      loadLedger().catch((e) => status(e.message, "err"));
    }, "Group by");
  };
  const chip = $("#ledSess");
  chip.hidden = !ledSession;
  $("#ledSessLabel").textContent = ledSession === "none" ? t("Without a session ID") : t("Session: {id}", { id: ledSession });
  const clear = $("#ledSessClear");
  clear.title = t("Clear filter");
  clear.setAttribute("aria-label", t("Clear filter"));
  clear.onclick = () => {
    ledSession = "";
    ledOwn("session");
    ledOffset = 0;
    loadLedger().catch((e) => status(e.message, "err"));
  };
  $("#ledReq").hidden = !ledRequested;
  const req = $("#ledReqLabel");
  req.textContent = ledRequested === "none" ? t("Without a model") : t("Model asked for: {model}", { model: ledReqName || ledRequested });
  req.title = req.textContent;
  const unreq = $("#ledReqClear");
  unreq.title = t("Clear filter");
  unreq.setAttribute("aria-label", t("Clear filter"));
  unreq.onclick = () => {
    ledRequested = ""; ledReqName = "";
    ledOwn("requested");
    ledOffset = 0;
    loadLedger().catch((e) => status(e.message, "err"));
  };
}

// the rows drawn, by key: a refresh builds again only the ones that changed
let ledRows = new Map();
// what a row's cells read besides the row: its language, the day (a time
// today has no date), the Routing page there to link, the currency
const ledRowEnv = () => [intlLang(), new Date().toDateString(), featuresOff.has("routing"), fmtCost({ cost: 1, unpriced: 0 })].join("|");

function renderLedger(quiet) {
  const l = ledger;
  const callers = l.callerKeys || [];
  const providers = l.providers || [];
  const missingAgent = ledAgent && !l.agents.some((a) => a.id === ledAgent);
  const missingProvider = ledProvider && !providers.some((p) => p.id === ledProvider);
  const accounts = l.accounts || [];
  const missingAccount = ledAccount && !accounts.some((a) => a.id === ledAccount);
  // "none": the calls no gateway key made, a choice beside the keys when
  // there are such calls, so one key's are told from the rest (#2521)
  const noKey = callers.length > 0 && (ledCallerKey === "none" || (l.by?.callerKey || []).some((s) => s.id === "none"));
  const missingCaller = ledCallerKey && ledCallerKey !== "none" && !callers.some((k) => k.id === ledCallerKey);
  const computers = computerOpts(l.computers);
  const missingComputer = ledComputer && !computers.some((c) => c.v === ledComputer);
  if (missingAgent || missingProvider || missingAccount || missingCaller || missingComputer) {
    if (missingComputer) ledComputer = "";
    if (missingAccount) ledAccount = "";
    if (missingAgent) ledAgent = "";
    if (missingProvider) ledProvider = "";
    if (missingCaller) ledCallerKey = "";
    ledOffset = 0;
    // Reload the rows too: this response still belongs to the missing filters.
    loadLedger().catch((e) => status(e.message, "err"));
    return;
  }
  const view = $("#view-usage");
  view.classList.remove("loading");
  view.removeAttribute("aria-busy");
  renderPeriod();
  renderArchive();

  // Requests shows cost in its summary bar / 4-card dashboard; keep #usageCost
  // empty so the top header never duplicates it.
  costHead("", "", "");

  // the filters: choices seen in the period, and failures alone
  sessPick($("#ledPurpose"), "All purposes", ledPurpose, purposeOptions(l.purposes || [], ledPurpose), "Purpose", (v) => { ledPurpose = v; ledOwn("purpose"); ledOffset = 0; loadLedger().catch((e) => status(e.message, "err")); });
  $("#ledPurpose").title = t("Purpose");
  sessPick($("#ledComputer"), "All computers", ledComputer, computers, "Computer", (v) => { ledComputer = v; ledOwn("computer"); ledOffset = 0; loadLedger().catch((e) => status(e.message, "err")); });
  sessPick($("#ledAgent"), "All agents", ledAgent, l.agents.map((a) => ({ v: a.id, name: a.name, note: "" })), "Agent", (v) => { ledAgent = v; ledOwn("agent"); ledOffset = 0; loadLedger().catch((e) => status(e.message, "err")); });
  sessPick($("#ledProvider"), "All providers", ledProvider, providers.map((p) => ({ v: p.id, name: t(p.name), note: p.deleted ? t("Deleted {date}", { date: new Date(p.deleted).toLocaleDateString(intlLang(), { year: "numeric", month: "short", day: "numeric" }) }) : "" })), "Provider", (v) => { ledProvider = v; ledOwn("provider"); ledOffset = 0; loadLedger().catch((e) => status(e.message, "err")); });
  ledProviderMore(providers.find((p) => p.id === ledProvider));
  // a model beside the provider (OHHHHHH05 on X): the models the other filters keep, by tokens;
  // the page's totals, cells and chart are then that model's, gateway and session-log calls alike
  sessPick($("#ledModel"), "All models", ledModel, (l.by?.model || []).filter((s) => s.id).map((s) => ({ v: s.id, name: s.id, note: t("{n} tokens", { n: fmtN(allTokens(s)) }) })), "Model", (v) => { ledModel = v; ledQuery = ""; $("#ledQ").value = ""; ledOwn("model"); ledOffset = 0; loadLedger().catch((e) => status(e.message, "err")); });
  sessPick($("#ledAccount"), "All accounts", ledAccount, accounts.map((a) => ({ v: a.id, name: a.name || a.id, note: [a.name && a.id, ...(a.providers || []).map((p) => t(p))].filter(Boolean).join(" · ") })), "Account", (v) => { ledAccount = v; ledOffset = 0; loadLedger().catch((e) => status(e.message, "err")); });
  sessPick($("#ledKey"), "All gateway keys", ledCallerKey, callers.map((k) => ({
    v: k.id, name: k.name, note: "",
  })).concat(noKey ? [{ v: "none", name: t("No gateway key"), note: "" }] : []), "Gateway keys", (v) => { ledCallerKey = v; ledOwn("callerKey"); ledOffset = 0; loadLedger().catch((e) => status(e.message, "err")); });
  const seg = $("#ledStatus");
  seg.replaceChildren();
  // every request, those the agent got an error for, those answered after
  // a try that failed first, and those whose reply named another model, with
  // how many there are over the whole period
  const shown = ledStatusOf(), swaps = l.swaps || 0;
  for (const [on, name] of [["", "All"], ["failed", "Failed"], ["retried", "Retried"], ["mismatch", "Model mismatches"]]) {
    const b = el("button", "opt" + (on === shown ? " on" : ""), t(name));
    b.type = "button";
    b.setAttribute("aria-pressed", on === shown ? "true" : "false");
    if (on === "retried") b.title = t("Show only the requests answered on a retry");
    if (on === "mismatch") {
      b.classList.add("mis");
      b.append(el("span", "n", " " + ledNum(swaps)));
      b.disabled = !swaps && on !== shown;
      b.title = t("Show only the requests whose reply named another model than the one asked for, over the whole period");
    }
    b.onclick = () => {
      if (on === ledStatusOf()) return;
      for (const x of seg.querySelectorAll(".opt")) x.classList.toggle("on", x === b);
      slide(seg, "ledStatus");
      ledShowStatus(on);
    };
    seg.append(b);
  }
  slide(seg, "ledStatus");
  ledGroupTools(l);
  $("#ledExport").disabled = !l.total;

  // The sources and their total as compact inline pills inside .fx-sum-head.
  // Each is a filter: picking one lists only its requests, and the total is
  // the way back. Its own numbers are counted with the pick cleared
  // (usage.RequestPage), so all pills stay switchable whichever is on.
  const via = $("#ledVia");
  const thru = l.through || { calls: 0 }, dir = l.direct || { calls: 0 }, rep = l.reported || { calls: 0 };
  if (thru.calls + dir.calls + rep.calls > 0) {
    const all = {};
    for (const k of ["calls", "errors", "input", "output", "cache_read", "cache_write", "cache_unknown", "cache_unknown_calls", "cost", "timed", "ttft_ms", "decode_ms", "decode_out"]) {
      all[k] = (thru[k] || 0) + (dir[k] || 0) + (rep[k] || 0);
    }
    const tile = (b, label, calls, tot, pick) => {
      const on = ledVia === pick;
      b.className = "blk led-via-pill" + (on ? " on" : "");
      b.type = "button";
      b.setAttribute("aria-pressed", on ? "true" : "false");
      b.title = (pick ? t("Show only these requests") : t("Show every request again")) + " · " + t("{n} tokens", { n: fmtN(allTokens(tot)) });
      b.replaceChildren(
        el("span", "k", t(label)),
        el("b", "v", ledNum(calls)),
        el("small", "sub", fmtN(allTokens(tot))),
      );
      b.onclick = () => {
        const next = ledVia === pick ? "" : pick;
        if (next === ledVia) return;
        for (const c of via.children) {
          c.classList.toggle("on", c === b && !!next || c === via.firstElementChild && !next);
          c.setAttribute("aria-pressed", c.classList.contains("on") ? "true" : "false");
        }
        ledVia = next;
        ledOwn("via");
        ledOffset = 0;
        loadLedger().catch((e) => status(e.message, "err"));
      };
      return b;
    };
    const n = rep.calls > 0 || ledVia === "reported" ? 4 : 3;
    let cells = [...via.children];
    if (cells.length !== n) {
      cells = cells.slice(0, n);
      while (cells.length < n) cells.push(el("button"));
      via.replaceChildren(...cells);
    }
    via.style.setProperty("--vias", String(n));
    tile(cells[0], "all requests", thru.calls + dir.calls + rep.calls, all, "");
    tile(cells[1], "through magpie", thru.calls, thru, "through");
    tile(cells[2], "not through magpie", dir.calls, dir, "direct");
    if (n === 4) tile(cells[3], "reported by apps", rep.calls, rep, "reported");
    via.hidden = false;
  } else {
    via.replaceChildren();
    via.hidden = true;
  }
  updateLedSum(l);
  const routeFilter = $("#ledRoute");
  routeFilter.hidden = !ledRoute;
  $("#ledRouteLabel").textContent = ledRouteInfo ? t("Request: {what}", { what: new Date(ledRouteInfo.time).toLocaleString(intlLang()) + " · " + ledRouteInfo.model }) : "";
  $("#ledRouteClear").title = t("Clear filter");
  $("#ledRouteClear").setAttribute("aria-label", t("Clear filter"));
  $("#ledRouteClear").onclick = () => {
    ledRouteOff();
    loadLedger().catch((e) => status(e.message, "err"));
  };
  renderLedgerDash(l);
  drawLedHeat();

  const wrap = $("#ledWrap");
  const pager = $("#ledPager");
  if (!l.total) {
    wrap.classList.add("none");
    const filtered = ledPurpose || ledDay || ledRoute || ledAgent || ledProvider || ledAccount || ledComputer || ledCallerKey || ledModel || ledVia || ledFailed || ledRetried || ledMis || ledSession || ledRequested || ledQuery.trim();
    const none = noCallsIn(period);
    wrap.replaceChildren(el("div", "led-none", filtered ? t("No requests match these filters.") : t(none)));
    ledRows = new Map();
    ledFit();
    ledHScroll();
    pager.hidden = true;
    $("#ledNote").textContent = "";
    return;
  }
  wrap.classList.remove("none");
  const note = t("Each request's tokens as its provider reported them; the cost estimated using effective model prices, including custom prices. Export CSV saves every page.");
  if (ledGrouping()) {
    ledRows = new Map();
    renderLedGroups(l, wrap);
    wrap.style.setProperty("--ledw", wrap.clientWidth + "px");
    ledFit(quiet);
    ledHScroll();
    ledGrow.disconnect();
    const first = wrap.querySelector("table.led");
    if (first) ledGrow.observe(first);
    pager.hidden = true;
    pager.replaceChildren();
    $("#ledNote").textContent = note;
    ledPopPlace();
    return;
  }
  ledGroupGot.clear();
  // the table shown stays, its rows that didn't change left where they are:
  // a page of rows laid out anew is ~100 ms, the few new ones next to nothing
  const old = wrap.querySelector(":scope > table.led");
  const table = old?.dataset.lang === intlLang() ? old : ledTableEl();
  const env = ledRowEnv();
  const drawn = new Map(), nodes = [];
  // (a row's details are drawn again: what couldn't be read is asked again)
  const put = (r, key, sig, tr) => {
    const open = ledOpen.has(key);
    tr.classList.toggle("open", open);
    tr.setAttribute("aria-expanded", open ? "true" : "false");
    drawn.set(key, { sig, tr });
    nodes.push(tr);
    if (open) nodes.push(ledDetail(r, LED_COLS.length));
  };
  for (const r of l.rows) {
    const key = ledKey(r), sig = env + JSON.stringify(r);
    const had = !drawn.has(key) && ledRows.get(key);
    if (had && had.sig === sig) { put(r, key, sig, had.tr); continue; }
    const tr = ledRowEl(r, key);
    put(r, key, sig, tr);
  }
  ledRows = drawn;
  // a body being read keeps its place as new requests come in
  const kept = new Map([...wrap.querySelectorAll("tr.led-detail")].map((d) => [d.dataset.key, [...d.querySelectorAll("pre")].map((p) => p.scrollTop)]));
  const body = table.tBodies[0];
  nodes.forEach((n, i) => {
    const cur = body.children[i];
    if (cur === n) return;
    if (cur?.classList.contains("led-detail") && n.classList.contains("led-detail") && cur.dataset.key === n.dataset.key) cur.replaceWith(n);
    else body.insertBefore(n, cur || null);
  });
  while (body.children.length > nodes.length) body.lastElementChild.remove();
  if (table !== old) wrap.replaceChildren(table);
  ledPopKeep(table);
  for (const d of table.querySelectorAll("tr.led-detail")) d.querySelectorAll("pre").forEach((p, i) => { const y = kept.get(d.dataset.key)?.[i]; if (y && p.scrollTop !== y) p.scrollTop = y; });
  wrap.style.setProperty("--ledw", wrap.clientWidth + "px");
  ledFit(quiet);
  ledHScroll();
  ledGrow.disconnect();
  ledGrow.observe(table);

  // a page at a time: the newest first
  pager.hidden = l.total <= LED_PAGE;
  pager.replaceChildren();
  if (!pager.hidden) {
    const prev = el("button", "text", t("Newer"));
    const next = el("button", "text", t("Older"));
    prev.disabled = l.offset <= 0;
    next.disabled = l.offset + l.rows.length >= l.total;
    prev.onclick = () => { ledOffset = Math.max(0, l.offset - LED_PAGE); loadLedger().catch((e) => status(e.message, "err")); };
    next.onclick = () => { ledOffset = l.offset + LED_PAGE; loadLedger().catch((e) => status(e.message, "err")); };
    pager.append(prev, el("span", "", t("{a}–{b} of {n}", { a: ledNum(l.offset + 1), b: ledNum(l.offset + l.rows.length), n: ledNum(l.total) })), next);
  }
  $("#ledNote").textContent = note;
  ledPopPlace();
}

{
  let typing = 0;
  $("#ledQ").oninput = (e) => {
    ledQuery = e.target.value;
    ledModel = "";
    ledOwn("model");
    clearTimeout(typing);
    typing = setTimeout(() => { ledOffset = 0; loadLedger().catch((err) => status(err.message, "err")); }, 250);
  };
  $("#ledQ").onkeydown = (e) => {
    if (e.key === "Escape" && e.target.value) { e.stopPropagation(); e.target.value = ""; ledQuery = ""; ledModel = ""; ledOwn("model"); ledOffset = 0; loadLedger().catch((err) => status(err.message, "err")); }
  };
  $("#ledExport").onclick = async () => {
    const b = $("#ledExport");
    // in a browser the file comes to it; in the app it goes to Downloads
    if (web) {
      const a = el("a");
      a.href = "api/usage/requests.csv?" + ledParams();
      a.download = "";
      a.click();
      return;
    }
    b.classList.add("busy");
    try {
      const r = await api("usage/requests/export?" + ledParams(), {});
      status(t(r.rows === 1 ? "Saved {n} request to {path}" : "Saved {n} requests to {path}", { n: ledNum(r.rows), path: r.path }), "ok");
    } catch (e) {
      status(e.message, "err");
    } finally {
      b.classList.remove("busy");
    }
  };
}

// ---------- sessions ----------
//
// The agents' own sessions, read from their session files: what each cost,
// and the command that picks it up again. A segment of the Usage page.

// A session's row and details, as this list and the Sessions page's
// (plugins/sessions/client.js) both draw them.

// sessModelNames lists models for a cost note, one an agent recorded no
// name for told as such: joined bare, the note read "Not counted: , with
// no known price" (tony, Discord)
const sessModelNames = (models) => [...new Set(models.map((m) => m || t("a model with no name")))].join(", ");

// wslBadge marks a session an agent ran in a WSL distro, read through
// \\wsl.localhost; its resume command runs it there through wsl.exe
function wslBadge(s) {
  const b = el("span", "badge wsl", "WSL " + s.wsl);
  b.title = t("In WSL {distro}: resumed there through wsl.exe", { distro: s.wsl });
  return b;
}

// sessModelsText: a session's models, the first two and how many more, and
// where magpie's gateway sent its calls, the most first: a routing group's
// member and the reasoning it was asked for
function sessModelsText(s) {
  const via = s.via?.length ? "→ " + [s.via[0].model, s.via[0].effort].filter(Boolean).join(" · ") + (s.via.length > 1 ? " +" + (s.via.length - 1) : "") : "";
  return sessModelNames(s.models.slice(0, 2).map((m) => m.model)) + (s.models.length > 2 ? " +" + (s.models.length - 2) : "") + (via ? " " + via : "");
}

// sessUsageDetail adds to a session's details what it spent by model, and
// what the gateway sent its calls to, at what reasoning; line(label, value)
// adds a line of the details
function sessUsageDetail(d, s, line) {
  if (s.models?.length) {
    const m = el("div", "sess-models");
    for (const x of s.models) {
      m.append(el("span", "model", x.model || t("a model with no name")),
        el("span", "n", t("{a} in · {b} out", { a: fmtN(x.input), b: fmtN(x.output) }) + (x.cache_read ? " · " + t("{n} cached", { n: fmtN(x.cache_read) }) : "") + (x.cache_write ? " · " + t("{n} written", { n: fmtN(x.cache_write) }) : "")),
        el("span", "c" + (x.priced ? "" : " none"), x.priced ? "≈" + fmtCost({ cost: x.cost }) : "—"));
    }
    d.append(m);
  }
  (s.via || []).forEach((v, i) => line(i ? "" : t("Routed"), viaText(v) + " · " + t("{n} tokens", { n: fmtN(v.tokens) }) + (v.credited ? " · " + ledCredits(v).textContent : "")));
}

// one place a session's calls went through magpie, in words
function viaText(v) {
  return `${v.provider}/${v.model}` + (v.effort ? " · " + v.effort : "") + " · " + t("{n} calls", { n: v.calls });
}

const ledExpanded = new WeakSet();
const LED_KINDS = { tool_use: "Tool call", tool_result: "Tool result", thinking: "Thinking", context: "Context", image: "Image" };
const LED_ROLES = { user: "You", assistant: "Assistant", tool: "Tool" };

// one thing said: who said it, and its words in a box; long ones show a part and
// unroll, and reasoning and what the agent put in itself are folded; model,
// when given, is said muted after it (a session's reader names the model
// of each reply, #2253)
function ledSaid(p, model) {
  const head = el("div", "cx-h");
  head.append(el("span", "cx-role " + p.role, t(LED_KINDS[p.kind] || LED_ROLES[p.role] || p.role)));
  if (p.name) head.append(el("code", "cx-name", p.name));
  if (model) {
    const m = el("span", "cx-model", model);
    m.title = t("Model") + ": " + model;
    head.append(m);
  }
  const words = el("pre", "cx-t", p.text);
  if (p.cut) words.append(el("em", "cx-cut", "\n" + t("… {n} more characters not shown", { n: ledNum(p.cut) })));
  if (p.kind === "thinking" || p.kind === "context") {
    const d = el("details", "cx-part fold");
    const sum = el("summary");
    sum.append(head);
    d.append(sum, words);
    return d;
  }
  const part = el("div", "cx-part");
  part.append(head, words);
  if (p.text.length > 700 || p.text.split("\n").length > 9) {
    part.classList.toggle("clamp", !ledExpanded.has(p));
    const more = el("button", "text cx-more", t(ledExpanded.has(p) ? "Collapse content" : "Show full content"));
    more.type = "button";
    more.onclick = () => {
      const clamped = part.classList.toggle("clamp");
      if (clamped) ledExpanded.delete(p); else ledExpanded.add(p);
      more.textContent = t(clamped ? "Show full content" : "Collapse content");
    };
    part.append(more);
  }
  return part;
}

const USAGE_TABS = [["usage", "Overview"], ["requests", "Requests"], ["sessions", "Sessions"], ["context", "Context"]];
let usageTab = "usage";
// the allowance cards drawn while the Overview is out of sight: none. A read
// of the quotas, a refresh or a page's summary asked for them on every page
// (the Gateway, Providers, Routing and Requests each drew them once to three
// times, 150-450 ms each on 14 accounts); they are drawn once when shown
let quotasStale = true, quotasStaleFrame = 0, quotasDrawnSig = "";
// what the cards were drawn from: the same on coming back (a read while away
// that brought nothing new, a minute not yet past) is no reason to draw them
// again, as upstream's read that changed nothing draws nothing
const quotasSig = () => JSON.stringify([quotas, quotaHistV, quotaLeft, quotaRange, quotaLayout, quotaStyle, window.quotaAllMode || "all", locale, state?.settings, Math.floor(Date.now() / 60e3)]);
try { const k = localStorage.getItem("magpie.usageTab"); if (USAGE_TABS.some(([id]) => id === k)) usageTab = k; } catch {}
let sessAgent = "all";
let sessQuery = "";
// The list is drawn in pages: every session is read (so the count beside it
// and the list agree), but a filter click or a keystroke in Search draws
// SESS_PAGE rows and no more, and "Show N more" appends the next page. A
// history of thousands rebuilt whole on every keystroke took ~300ms a
// keystroke on a fast Mac (yetone, #1019). sessShown resets to one page
// whenever the filters change, so what is drawn never grows with the history.
const SESS_PAGE = 200;
let sessShown = SESS_PAGE;
// What the last draw put in the list, for the note under it to say: drawn is
// the rows drawn and total the rows the filters kept — the same list, so a
// search that matches one session says "1 session", never "1 of 2600" (the
// note is about the list, not about every session on the computer).
let sessDrawn = null, sessTotal = null;
// what the drawn list was filtered by, so a redraw from the same filters
// keeps the pages opened and a changed one starts again at the first
let sessListKey = null;
// A list opened past its first page draws only the rows in and near sight,
// between two gaps as tall as the rows above and below them; scrolled, it
// draws the next ones. Drawn whole, the 13th "Show more" over 2,600
// sessions took 0.7s here and 4s at a quarter of the speed, 40k nodes in
// the page. A row's height is kept once drawn, one not yet drawn taken as
// the average of those.
const sessWin = { items: [], els: new Map(), above: null, below: null, soon: 0 };
const sessHeights = new Map();
let sessHeightsAt = "";
function drawSessWin() {
  const w = sessWin, box = $("#sessList"), view = $("#view-usage");
  if (!w.above?.isConnected) return;
  const n = w.items.length;
  // out of sight nothing has a height or a place: the rows drawn stay as
  // they are, for the page to come back to
  const live = !!box.offsetParent;
  if (!live && w.above.nextElementSibling !== w.below) return;
  const at = box.clientWidth + "|" + document.documentElement.lang;
  if (live && at !== sessHeightsAt) { sessHeightsAt = at; sessHeights.clear(); }
  const off = new Float64Array(n + 1);
  const sum = () => {
    let all = 0;
    for (const h of sessHeights.values()) all += h;
    const est = sessHeights.size ? all / sessHeights.size : 47;
    for (let i = 0; i < n; i++) off[i + 1] = off[i] + (sessHeights.get(sessKey(w.items[i])) ?? est);
  };
  sum();
  // the first row in sight, and where: it stays there
  const top = view.getBoundingClientRect().top;
  let anchor = null, anchorAt = 0;
  for (let e = w.above.nextElementSibling; e && e !== w.below; e = e.nextElementSibling) {
    const r = e.getBoundingClientRect();
    if (r.bottom > top) { anchor = e; anchorAt = r.top; break; }
  }
  const y = top - w.above.getBoundingClientRect().top, vh = view.clientHeight, over = Math.max(vh, 300);
  let i0 = 0, i1 = n;
  while (i0 < n - 1 && off[i0 + 1] <= y - over) i0++;
  for (let i = i0; i < n; i++) if (off[i] >= y + vh + over) { i1 = i; break; }
  // a row unfolded or folded in place (sessionItem) is taken as it is now,
  // and one kept from before that isn't as sessListOpen says made again
  for (const e of box.children) if (e.sess) w.els.set(sessKey(e.sess), e);
  const open = featuresOff.has("sessions") ? sessListOpen : "";
  const drawn = w.items.slice(i0, i1).map((s) => {
    const k = sessKey(s);
    let e = w.els.get(k);
    if (!e || e.classList.contains("open") !== (open === k)) w.els.set(k, e = sessionItem(s));
    return e;
  });
  // the gaps first: rows swapped under gaps of before shortened the page
  // for a moment, and a view near its foot was pulled up with it
  w.above.style.height = off[i0] + "px";
  w.below.style.height = off[n] - off[i1] + "px";
  // only the rows out of place move: one focused stays focused
  const want = new Set(drawn);
  for (let e = w.above.nextElementSibling; e && e !== w.below;) { const next = e.nextElementSibling; if (!want.has(e)) e.remove(); e = next; }
  let to = w.above.nextElementSibling;
  for (const e of drawn) { if (e === to) to = to.nextElementSibling; else box.insertBefore(e, to); }
  if (live) {
    for (const e of drawn) sessHeights.set(sessKey(e.sess), e.getBoundingClientRect().height);
    sum();
  }
  w.above.style.height = off[i0] + "px";
  w.below.style.height = off[n] - off[i1] + "px";
  if (anchor?.isConnected) {
    const moved = anchor.getBoundingClientRect().top - anchorAt;
    if (Math.abs(moved) >= 0.5) view.scrollTop += moved;
  }
}
const sessWinSoon = () => {
  if (sessWin.soon || !sessWin.above?.isConnected) return;
  sessWin.soon = requestAnimationFrame(() => { sessWin.soon = 0; drawSessWin(); });
};
// The totals and the chart are every session's, by day, over a range; the
// list is the latest sessions within it. [id, name, days (0: all)]
const SESS_RANGES = [["today", "Today", 1], ["7d", "7 days", 7], ["30d", "30 days", 30], ["90d", "90 days", 90], ["all", "All", 0]];
let sessRange = "30d";
// what the activity chart counts each day
const SESS_METRICS = [["tokens", "Tokens"], ["output", "Output tokens"], ["messages", "Messages"], ["sessions", "Sessions"], ["cost", "Cost"], ["active", "Active"]];
let sessMetric = "tokens";
// what the top sessions are the top by
const SESS_TOPS = [["tokens", "Tokens"], ["cost", "Cost"], ["active", "Active"]];
let sessTopBy = "tokens";
try {
  const r = localStorage.getItem("magpie.sessRange");
  if (SESS_RANGES.some(([id]) => id === r)) sessRange = r;
  const m = localStorage.getItem("magpie.sessMetric");
  if (SESS_METRICS.some(([id]) => id === m)) sessMetric = m;
  const b = localStorage.getItem("magpie.sessTop");
  if (SESS_TOPS.some(([id]) => id === b)) sessTopBy = b;
} catch {}
let sessStats = null; // { from, to, days: [{ date, usage, active }], agents } for sessRange
let sessModel = ""; // "" for every model
let sessFolder = ""; // "" for every folder
// the sessions of the range summed up under the filters, by the server:
// { count, median, p90, days, top: { tokens, cost, active } }, and the
// query it answers
let sessOver = null;
let sessOverAt = "";
let sessOverLoading = "";
let sessTopOpen = ""; // the top session opened to its details
let sessListOpen = ""; // with the Sessions page switched off, the listed session opened here to its details (#2311)
const sessFull = new Map(); // a top session's key → the session read whole, or "…" while it is read

function renderUsageTab() {
  const seg = $("#usageTab");
  seg.replaceChildren();
  for (const [id, name] of USAGE_TABS) {
    const b = el("button", "opt" + (id === usageTab ? " on" : ""), t(name));
    b.onclick = () => {
      if (id === usageTab) return;
      if (usageTab === "requests") ledLeave();
      usageTab = id;
      try { localStorage.setItem("magpie.usageTab", id); } catch {}
      $("#usageCost").replaceChildren();
      // to the Overview is to the allowances (#1588)
      loadUsage(id === "usage").catch((e) => status(e.message, "err"));
    };
    seg.append(b);
  }
  slide(seg, "usageTab");
  const on = usageTab === "sessions";
  // the Context tab has its own range, in its pane
  $("#period").hidden = on || usageTab === "context";
  const srcEl = $("#usageSource");
  if (srcEl) srcEl.hidden = usageTab !== "usage";
  $("#sessRange").hidden = !on;
  $("#ctxRange").hidden = usageTab !== "context";
  $("#usagePane").hidden = usageTab !== "usage";
  $("#ledgerPane").hidden = usageTab !== "requests";
  $("#sessionsPane").hidden = !on;
  $("#contextPane").hidden = usageTab !== "context";
  if (quotasStale && quotas && view === "usage" && usageTab === "usage" && !quotasStaleFrame) {
    // the page shows first, with the cards as they were; they are drawn
    // anew on the next frame, outside the click that opened it
    quotasStaleFrame = requestAnimationFrame(() => {
      quotasStaleFrame = 0;
      if (!quotasStale || view !== "usage" || usageTab !== "usage") return;
      if (quotasSig() === quotasDrawnSig && $("#subscriptionUsage").hasChildNodes()) { quotasStale = false; return; }
      renderQuotas();
    });
  }
}

const sessDays = () => SESS_RANGES.find(([id]) => id === sessRange)[2];
async function loadSessions() {
  const first = !sessions || !sessStats;
  if (first) renderSessionsLoading();
  const range = sessRange, q = sessOverQ();
  const stop = first ? sessWatchIndex() : () => {};
  let s, st, o;
  try {
    [s, st, o] = await Promise.all([api("sessions"), api("sessions/stats?days=" + sessDays()), sessOverview(q)]);
  } finally { stop(); }
  if (range !== sessRange) return; // another range was picked meanwhile; its load draws
  const fresh = q === sessOverQ(); // no filter changed meanwhile
  // an answer the same as the last is the object read then (api's sameReads)
  if (sessions && sessStats && sameRead(s, sessions) && sameRead(st, sessStats) &&
    (!fresh || JSON.stringify(o) === JSON.stringify(sessOver))) return;
  sessions = s;
  sessStats = st;
  if (fresh) { sessOver = o; sessOverAt = q; }
  if (view === "usage" && usageTab === "sessions") renderSessions();
}

// sessOverview reads a query's overview, once while a read of it is under
// way: the page's reload, a filter's and a range's each asked for their
// own, and over a long history each read is a long one (#2278)
const sessOverReads = new Map();
function sessOverview(q) {
  let read = sessOverReads.get(q);
  if (!read) {
    read = api("sessions/overview?" + q).finally(() => sessOverReads.delete(q));
    sessOverReads.set(q, read);
  }
  return read;
}

// the overview's query: the range and the filters
const sessOverQ = () => new URLSearchParams({ days: sessDays(), agent: sessAgent === "all" ? "" : sessAgent, model: sessModel, cwd: sessFolder }).toString();
// loadSessOverview reads the overview again when a filter changes, and draws
// the page once it is in; one read at a time for a query
function loadSessOverview() {
  const q = sessOverQ();
  if (sessOverLoading === q) return;
  sessOverLoading = q;
  const done = () => { if (sessOverLoading === q) sessOverLoading = ""; };
  sessOverview(q).then((o) => {
    done();
    if (q !== sessOverQ()) return;
    sessOver = o;
    sessOverAt = q;
    if (view === "usage" && usageTab === "sessions" && sessions && sessStats) renderSessions();
  }, (e) => { done(); status(e.message, "err"); });
}

function renderSessionsLoading() {
  const view = $("#view-usage");
  view.classList.add("loading");
  view.setAttribute("aria-busy", "true");
  $("#usageCost").replaceChildren(el("span", "skeleton sk-cost"));
  renderSessRange(true);
  $("#sessAgent").hidden = $("#sessModel").hidden = $("#sessFolder").hidden = true;
  $("#sessChart").hidden = true;
  $("#sessGrid").hidden = true;
  $("#sessListHead").hidden = true;
  const stats = $("#sessStats");
  stats.classList.remove("empty");
  stats.classList.add("six");
  stats.replaceChildren();
  for (let i = 0; i < 6; i++) {
    const tile = el("div", "kpi loading-kpi");
    tile.append(el("span", "skeleton sk-number"), el("span", "skeleton sk-label"));
    stats.append(tile);
  }
  const list = $("#sessList");
  list.hidden = false;
  list.replaceChildren();
  for (let i = 0; i < 4; i++) {
    const r = el("div", "row sess-sk");
    r.append(el("span", "skeleton sk-title"), el("span", "skeleton sk-line short"));
    list.append(r);
  }
  $("#sessNote").textContent = t("Reading the agents' session files…");
}

const SESS_INDEX_SHOW = 700;

// sessWatchIndex asks how far the reading of the session files has got
// while the page waits on it; a read of the kept index, over in a moment,
// shows the skeleton alone, and one that takes a while the indexing show.
// It returns the stop.
function sessWatchIndex() {
  let on = true, timer = 0, shown = false, since = 0;
  const tick = async () => {
    if (!on) return;
    let p = null;
    try { p = await api("sessions/progress"); } catch {}
    if (!on) return;
    // only a real indexing run is shown: a read of the kept index, however
    // long, keeps the skeleton, and so does the catch-up read of the few
    // files the agents wrote to since (every reload has some, while an agent
    // is at work), over well before SESS_INDEX_SHOW; the show would play
    // again from nought for it
    since = p?.indexing ? since || Date.now() : 0;
    const long = since && Date.now() - since >= SESS_INDEX_SHOW;
    if (p && (long || shown) && view === "usage" && usageTab === "sessions") {
      const stats = $("#sessStats");
      let hero = stats.querySelector(".sess-indexing");
      if (!hero) {
        hero = sessIndexHero();
        stats.replaceChildren(hero);
      }
      // an earlier watch's stop may have taken the class off the hero kept
      stats.classList.add("indexing");
      shown = true;
      hero.update(p);
    }
    timer = setTimeout(tick, 350);
  };
  timer = setTimeout(tick, 150);
  return () => {
    on = false;
    clearTimeout(timer);
    if (shown) $("#sessStats").classList.remove("indexing");
  };
}

// sessIndexHero is the show put on while the session files are read: the
// words and how far it has got on the left, on the right a field of dots, the
// heatmap's cells, that light up as the files land, a wave running through
// them; a hairline along the foot. Still with reduced motion.
const SESS_TIPS = [
  "Read once, kept: after this the page opens from the index in a blink",
  "Only what changed is read again, from where it was left",
  "Every session is read on this computer; nothing leaves it",
  "The biggest files go first, so none is left running on alone",
];
function sessIndexHero() {
  const hero = el("div", "sess-indexing");
  hero.setAttribute("role", "status");
  const field = el("div", "si-field");
  const cv = el("canvas", "si-canvas");
  cv.setAttribute("aria-hidden", "true");
  field.append(cv);
  const words = el("div", "si-words");
  const head = el("div", "si-head");
  head.append(el("i", "si-spin"), el("span", "si-title", t("Indexing your sessions")));
  const pct = el("div", "si-pct");
  const num = el("b", "", "");
  pct.append(num, el("span", "", "%"));
  const line = el("div", "si-line", t("Looking for session files…"));
  const tip = el("div", "si-tip", t(SESS_TIPS[0]));
  words.append(head, pct, line, tip);
  const bar = el("div", "si-bar");
  const fill = el("i", "");
  bar.append(fill);
  hero.append(words, field, bar);

  const reduced = calm();
  let frac = 0, shown = 0, known = false, tipAt = Date.now(), tipI = 0, rate = 0, last = null;
  let done = false;
  hero.update = (p) => {
    if (!(p.indexing && p.bytes > 0) && known) {
      // the run is over while the page is put together: held full, never
      // back to the unknown state or a second run from nought
      if (!done) {
        done = true;
        frac = 1;
        fill.style.width = "100%";
        hero.classList.add("done");
        line.textContent = t("Indexed · putting the page together…");
      }
      return;
    }
    if (done) return;
    known = !!p.indexing && p.bytes > 0;
    const f = known ? Math.min(1, p.read / p.bytes) : 0;
    // a steady speed, for the time left
    if (known && last && p.read > last.read) {
      const r = (p.read - last.read) / ((Date.now() - last.at) / 1000);
      rate = rate ? rate * 0.8 + r * 0.2 : r;
    }
    if (known) last = { read: p.read, at: Date.now() };
    frac = Math.max(frac, f);
    hero.classList.toggle("known", known);
    fill.style.width = known ? (frac * 100).toFixed(1) + "%" : "";
    if (known) {
      line.textContent = t("{done} of {files} files · {read} of {bytes}", { done: fmtN(p.done), files: fmtN(p.files), read: fmtBytes(p.read), bytes: fmtBytes(p.bytes) });
      const left = rate > 0 ? (p.bytes - p.read) / rate : 0;
      if (left > 3) line.textContent += " · " + t("about {t} left", { t: left < 60 ? t("{n}s", { n: Math.ceil(left) }) : t("{n} min", { n: Math.ceil(left / 60) }) });
    } else line.textContent = t("Reading the kept index…");
    if (Date.now() - tipAt > 4500) {
      tipAt = Date.now();
      tipI = (tipI + 1) % SESS_TIPS.length;
      tip.classList.remove("in");
      void tip.offsetWidth;
      tip.textContent = t(SESS_TIPS[tipI]);
      tip.classList.add("in");
    }
    if (reduced) paint(0);
  };

  // the drawing: each dot has its turn, mostly left to right, a little
  // scattered, so the edge of what is read is ragged like rain landing
  const ctx = cv.getContext("2d");
  const GAP = 14;
  let W = 0, H = 0, dpr = 1, dots = [], ink = "#1c1c21", accent = "#4f46e5", frame = 0;
  const colours = () => {
    const c = getComputedStyle(hero);
    ink = c.getPropertyValue("--fg").trim() || ink;
    accent = c.getPropertyValue("--accent").trim() || accent;
  };
  const size = () => {
    dpr = devicePixelRatio || 1;
    const r = cv.getBoundingClientRect();
    if (!r.width || !r.height) return false;
    if (r.width !== W || r.height !== H) {
      W = r.width; H = r.height;
      cv.width = Math.round(W * dpr); cv.height = Math.round(H * dpr);
      const cols = Math.max(1, Math.floor((W - 4) / GAP)), rows = Math.max(1, Math.floor((H - 4) / GAP));
      const ox = (W - (cols - 1) * GAP) / 2, oy = (H - (rows - 1) * GAP) / 2;
      dots = [];
      for (let j = 0; j < rows; j++) for (let i = 0; i < cols; i++) {
        const seed = Math.random();
        dots.push({ x: ox + i * GAP, y: oy + j * GAP, nx: cols > 1 ? i / (cols - 1) : 0, ny: rows > 1 ? j / (rows - 1) : 0, seed, turn: (cols > 1 ? i / (cols - 1) : 0) * 0.86 + seed * 0.14 });
      }
    }
    return true;
  };
  function paint(now) {
    if (!size()) return;
    if (frame++ % 30 === 0) colours();
    const T = now / 1000;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, W, H);
    shown += (frac - shown) * (reduced ? 1 : 0.06);
    // unknown: a band of light sweeps across and on again
    const scan = ((T * 0.32) % 1.4) - 0.2;
    // a faint glow where the reading is
    const gx = (known ? shown * 0.86 + 0.07 : scan) * W;
    const glow = ctx.createRadialGradient(gx, H / 2, 0, gx, H / 2, H * 0.9);
    glow.addColorStop(0, hexA(accent, reduced ? 0.06 : 0.1));
    glow.addColorStop(1, hexA(accent, 0));
    ctx.fillStyle = glow;
    ctx.fillRect(0, 0, W, H);
    for (const d of dots) {
      const wave = reduced ? 0.5 : 0.5 + 0.5 * Math.sin(d.nx * 7 + d.ny * 2.4 - T * 1.5 + d.seed * 0.8);
      let a = 0.08 + 0.05 * wave, r = 1.05 + 0.2 * wave, c = ink;
      if (known) {
        const since = shown - d.turn;
        if (since >= 0) {
          // read: resting in the accent, just landed brighter and bigger
          const fresh = Math.max(0, 1 - since / 0.07);
          c = accent;
          a = 0.4 + 0.32 * wave * (0.3 + d.seed) + 0.5 * fresh;
          r = 1.25 + 0.25 * wave + 1.1 * fresh * fresh;
        } else if (since > -0.035 && !reduced) {
          // about to land: a flicker
          const near = 1 + since / 0.035;
          if (Math.sin(T * 9 + d.seed * 40) > 0.3) { c = accent; a = 0.1 + 0.35 * near; }
        }
      } else if (!reduced) {
        const g = Math.exp(-(((d.nx - scan) / 0.07) ** 2));
        if (g > 0.02) { c = accent; a = Math.max(a, 0.9 * g * (0.55 + 0.45 * d.seed)); r += 1 * g; }
      }
      ctx.globalAlpha = Math.min(1, a);
      ctx.fillStyle = c;
      ctx.beginPath();
      ctx.arc(d.x, d.y, r, 0, Math.PI * 2);
      ctx.fill();
    }
    ctx.globalAlpha = 1;
    num.textContent = known ? String(Math.floor(shown * 100)) : "";
  }
  // it runs until the page takes it away, pausing while hidden
  const viewEl = $("#view-usage"), paneEl = $("#sessionsPane");
  const heroVis = () => hero.isConnected && !document.hidden && !viewEl?.hidden && !paneEl?.hidden;
  let heroRaf = 0;
  const obs = new MutationObserver(() => wake());
  const cleanup = () => { obs.disconnect(); document.removeEventListener("visibilitychange", wake); };
  const loop = (now) => {
    heroRaf = 0;
    if (!hero.isConnected) { cleanup(); return; }
    if (!heroVis()) return;
    paint(now);
    heroRaf = requestAnimationFrame(loop);
  };
  const wake = () => {
    if (!hero.isConnected) { cleanup(); return; }
    if (!reduced && heroVis() && !heroRaf) heroRaf = requestAnimationFrame(loop);
  };
  if (!reduced) {
    if (viewEl) obs.observe(viewEl, { attributes: true, attributeFilter: ["hidden"] });
    if (paneEl) obs.observe(paneEl, { attributes: true, attributeFilter: ["hidden"] });
    document.addEventListener("visibilitychange", wake);
    heroRaf = requestAnimationFrame(loop);
  } else {
    requestAnimationFrame(() => paint(0));
  }
  return hero;
}
// hexA is a #rrggbb colour at an alpha
function hexA(hex, a) {
  const m = /^#?([0-9a-f]{6})$/i.exec(hex.trim());
  if (!m) return `rgba(79,70,229,${a})`;
  const n = parseInt(m[1], 16);
  return `rgba(${n >> 16},${(n >> 8) & 255},${n & 255},${a})`;
}
const sessKey = (s) => s.agent + ":" + s.id;
const sessTokens = (s) => s.input + s.output;
// a session's cost: "—" when none of its models has a known price
function sessCost(s) {
  if (!s.models.some((m) => m.priced && (m.input || m.output || m.cache_read || m.cache_write))) return "—";
  return "≈" + fmtCost({ cost: s.cost, unpriced: s.unpriced });
}
// the range picker, in the page's head where the Overview's period is
function renderSessRange(loading) {
  const seg = $("#sessRange");
  seg.replaceChildren();
  for (const [id, name] of SESS_RANGES) {
    const b = el("button", "opt" + (id === sessRange ? " on" : ""), t(name));
    b.disabled = !!loading;
    b.onclick = () => {
      if (id === sessRange) return;
      sessRange = id;
      try { localStorage.setItem("magpie.sessRange", id); } catch {}
      sessStats = null;
      loadSessions().catch((e) => status(e.message, "err"));
    };
    seg.append(b);
  }
  slide(seg, "sessRange");
}

// a "YYYY-MM-DD" as a local date, and back
const sessDate = (d) => { const [y, m, day] = d.split("-").map(Number); return new Date(y, m - 1, day); };
const sessISO = (d) => `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;
const sessDay = (d) => d.toLocaleDateString(intlLang(), { month: "short", day: "numeric" });
// a length of time, as hours and minutes
function fmtDur(sec) {
  const m = Math.round(sec / 60);
  if (!sec) return "0";
  if (m < 1) return t("<1m");
  if (m < 60) return t("{m}m", { m });
  return t("{h}h {m}m", { h: Math.floor(m / 60), m: m % 60 });
}

function renderSessions() {
  const view = $("#view-usage");
  view.classList.remove("loading");
  view.removeAttribute("aria-busy");
  renderSessRange();
  const all = sessions?.sessions || [];
  const st = sessStats || { from: "", to: "", days: [], agents: {} };
  const rows = st.days.flatMap((d) => d.usage.map((u) => ({ ...u, date: d.date })));
  const acts = st.days.flatMap((d) => d.active.map((a) => ({ ...a, date: d.date })));

  // the agent filter is a menu, as the model and folder ones beside it: a
  // strip of a segment per agent ran past the window with a dozen of them
  // in range, and scrolled sideways to reach the last
  // a session is under the agent it ran in: s.app, when its files are
  // another's (Claude Desktop's Code tab's, in Claude Code's folder)
  const agents = [...new Map([...all.map((s) => [s.app || s.agent, s.name]), ...Object.entries(st.agents || {})]).entries()];
  if (sessAgent !== "all" && !agents.some(([id]) => id === sessAgent)) sessAgent = "all";

  // the model and folder filters offer what the range has, under the other filters
  const byAgent = (x) => sessAgent === "all" || (x.app || x.agent) === sessAgent;
  const byModel = (x) => !sessModel || x.model === sessModel;
  const byFolder = (x) => !sessFolder || x.cwd === sessFolder;
  const spent = (list, key) => {
    const m = new Map();
    for (const r of list) if (r[key]) m.set(r[key], (m.get(r[key]) || 0) + r.input + r.output);
    return [...m.entries()].sort((a, b) => b[1] - a[1]);
  };
  const models = spent(rows.filter((r) => byAgent(r) && byFolder(r)), "model").map(([v, n]) => ({ v, name: v, note: t("{n} tokens", { n: fmtN(n) }) }));
  const folders = spent(rows.filter((r) => byAgent(r) && byModel(r)), "cwd").map(([v, n]) => ({ v, name: baseName(v), note: v + " · " + t("{n} tokens", { n: fmtN(n) }) }));
  const agentSpent = new Map(spent(rows.filter((r) => byModel(r) && byFolder(r)), "agent"));
  const agentOpts = agents.map(([v, name]) => ({ v, name: name || v, note: agentSpent.has(v) ? t("{n} tokens", { n: fmtN(agentSpent.get(v)) }) : "" }))
    .sort((a, b) => (agentSpent.get(b.v) || 0) - (agentSpent.get(a.v) || 0));
  sessPick($("#sessAgent"), "All agents", sessAgent === "all" ? "" : sessAgent, agentOpts, "Agent", (v) => { sessAgent = v || "all"; renderSessions(); });
  sessPick($("#sessModel"), "All models", sessModel, models, "Model", (v) => { sessModel = v; renderSessions(); });
  sessPick($("#sessFolder"), "All folders", sessFolder, folders, "Folder", (v) => { sessFolder = v; renderSessions(); });

  // the list: the sessions at work in the range, under every filter. Which
  // ones were at work is the range's own answer (st.keys, the sessions
  // stats counted), not a guess from s.last: a session's file goes on being
  // written after its last call — a fork's seed, a setting — so one whose
  // last line falls in the range spent nothing in it, and it was listed but
  // not counted, the note beside the list saying more than the KPI above it.
  const inRange = st.keys ? new Set(st.keys) : null;
  const from = !inRange && sessDays() && st.from ? sessDate(st.from) : null;
  const q = sessQuery.trim().toLowerCase();
  const list = all.filter((s) => byAgent(s) && (!sessFolder || s.cwd === sessFolder) &&
    (!sessModel || s.models.some((m) => m.model === sessModel)) &&
    (inRange ? inRange.has(s.agent + ":" + s.id) : !from || new Date(s.last) >= from) &&
    (!q || [s.title, s.cwd, s.id, s.name, ...s.models.map((m) => m.model)].some((x) => (x || "").toLowerCase().includes(q))));

  // the range's totals, of every session under the filters
  const used = rows.filter((r) => byAgent(r) && byModel(r) && byFolder(r));
  const tot = { input: 0, output: 0, cache_read: 0, cache_write: 0, cost: 0, unpriced: 0 };
  const unpriced = new Set();
  for (const r of used) {
    for (const k of ["input", "output", "cache_read", "cache_write", "cost"]) tot[k] += r[k];
    if (!r.priced) unpriced.add(r.model);
  }
  tot.unpriced = unpriced.size;
  // active time isn't told apart by model
  const active = sessModel ? null : acts.filter((a) => byAgent(a) && byFolder(a)).reduce((n, a) => n + a.seconds, 0);

  const c = tot.cost ? fmtCost(tot) : "";
  const unpricedNote = tot.unpriced ? t("Not counted: {models}, with no known price", { models: sessModelNames([...unpriced]) }) : t("Estimated using effective model prices, including custom prices");
  // a session's models are counted, not its calls: the agents' files price by model
  const unpricedModels = tot.unpriced ? t(tot.unpriced === 1 ? "{n} model unpriced" : "{n} models unpriced", { n: tot.unpriced }) : "";
  costHead(c, unpricedModels, unpricedNote);

  // the overview is read again for the filters as they are now; until it is
  // in, the last one stands, dimmed
  if (sessOverAt !== sessOverQ()) loadSessOverview();
  const ov = sessOver || {};
  const stale = sessOverAt !== sessOverQ();

  const stats = $("#sessStats");
  stats.replaceChildren();
  const box = $("#sessList");
  box.replaceChildren();
  const chart = $("#sessChart");
  const grid = $("#sessGrid");
  const head = $("#sessListHead");
  if (!used.length && !list.length) {
    stats.classList.remove("six");
    stats.classList.add("empty");
    const filtered = sessAgent !== "all" || sessModel || sessFolder || q;
    stats.append(el("div", "none", !all.length && !rows.length ? t("No sessions yet. Claude Code's, Codex's, Hermes, OpenCode's and Pi's sessions on this computer show up here, with what each cost and the command that resumes it.") : filtered ? t("No session matches.") : t("Nothing in this range.")));
    if (from && all.some((s) => byAgent(s) && byFolder(s) &&
      (!sessModel || s.models.some((m) => m.model === sessModel)) &&
      (!q || [s.title, s.cwd, s.id, s.name, ...s.models.map((m) => m.model)].some((x) => (x || "").toLowerCase().includes(q))))) {
      stats.firstChild.textContent = t("No sessions in this range");
      const history = el("button", "text sess-show-history", t("All sessions"));
      history.onclick = () => {
        sessRange = "all";
        try { localStorage.setItem("magpie.sessRange", sessRange); } catch {}
        sessStats = null;
        loadSessions().catch((e) => status(e.message, "err"));
      };
      stats.append(history);
    }
    box.hidden = true;
    chart.hidden = true;
    grid.hidden = true;
    sessDrawn = 0;
    sessTotal = 0;
    // the search stays where it was typed, to be cleared
    head.hidden = !q;
  } else {
    stats.classList.remove("empty");
    stats.classList.add("six");
    const tile = (n, label, sub, title, cls) => {
      const e = el("div", "kpi" + (cls ? " " + cls : ""));
      if (title) e.title = title;
      // a figure never wraps: a tile a line taller moves the page when a
      // filter shortens it; a time's units step down, as the Health app's do
      const b = el("b", "");
      if (cls?.includes("dur")) for (const part of n.split(/(\d+)/)) part && b.append(/^\d+$/.test(part) ? part : el("i", "u", part.trim()));
      else b.textContent = n;
      b.title = n;
      e.append(b, el("span", "", label));
      if (sub) e.append(el("small", "", sub));
      stats.append(e);
    };
    const days = new Set(used.map((r) => r.date)).size;
    // how many sessions, and what the middle one and the one in ten spent
    tile(ov.count == null ? "—" : fmtN(ov.count), t("sessions"), ov.count ? t("median {m} · p90 {p}", { m: fmtN(ov.median), p: fmtN(ov.p90) }) : "",
      t("Tokens in and out per session: the middle session's, and what nine in ten stay under"), stale ? "stale" : "");
    tile(fmtN(tot.input + tot.output), t("tokens"), t("{a} in · {b} out", { a: fmtN(tot.input), b: fmtN(tot.output) }));
    tile(c ? "≈" + c : "—", t("cost"), unpricedModels || t("at effective prices"), unpricedNote);
    // input leaves out what was read from the cache and written to it
    const prompt = tot.input + tot.cache_read + tot.cache_write;
    tile(fmtN(tot.cache_read), t("cache read"), tot.cache_read && prompt ? t("hit rate {p}", { p: Math.round(100 * tot.cache_read / prompt) + "%" }) : "", tot.cache_write ? t("{n} written", { n: fmtN(tot.cache_write) }) : "");
    tile(active == null ? "—" : fmtDur(active), t("active"), active == null ? t("not kept by model") : t(days === 1 ? "on {n} day" : "on {n} days", { n: days }),
      t("The time the sessions were at work: the pauses between one message and the next, each under five minutes"), "dur");
    // how many folders, and how much of it the first took
    const byCwd = sessSums(used, "cwd");
    const lead = byCwd[0], spentAll = byCwd.reduce((n, f) => n + f.n, 0);
    tile(String(byCwd.length), t("projects"), !lead ? "" : byCwd.length > 1 && spentAll ? t("{p} in {name}", { p: Math.round(100 * lead.n / spentAll) + "%", name: baseName(lead.v) }) : baseName(lead.v), lead?.v || "");

    const actsIn = sessModel ? null : acts.filter((a) => byAgent(a) && byFolder(a));
    renderSessChart(chart, st, used, ov, actsIn);
    grid.hidden = false;
    // the folders and models to pick from, as the pickers offer them
    sessBars($("#sessProjects"), "Projects", sessSums(rows.filter((r) => byAgent(r) && byModel(r)), "cwd"), sessFolder, (v) => { sessFolder = v; renderSessions(); }, baseName);
    sessBars($("#sessModels"), "Models", sessSums(rows.filter((r) => byAgent(r) && byFolder(r)), "model"), sessModel, (v) => { sessModel = v; renderSessions(); }, (v) => v);
    renderSessHours($("#sessHours"), actsIn);
    renderSessTop();
    renderSessShape();
    renderSessTools();
    renderSessSkills();
    head.hidden = !list.length && !q;
    box.hidden = !list.length && !q;
    // a page of the list, not all of it: the same filters keep the pages
    // opened, a changed one starts at the first (see sessListKey)
    const key = [sessAgent, sessModel, sessFolder, sessRange, q].join("\0");
    if (key !== sessListKey) { sessListKey = key; sessShown = SESS_PAGE; }
    const page = list.slice(0, sessShown);
    sessDrawn = page.length;
    sessTotal = list.length;
    sessWin.above = null;
    if (page.length > SESS_PAGE) {
      Object.assign(sessWin, { items: page, els: new Map(), above: el("div", "sess-gap"), below: el("div", "sess-gap") });
      for (const g of [sessWin.above, sessWin.below]) g.setAttribute("aria-hidden", "true");
      box.append(sessWin.above, sessWin.below);
    } else for (const s of page) box.append(sessionItem(s));
    if (list.length > page.length) {
      const more = el("button", "text sess-page-more");
      more.textContent = t("Show {n} more", { n: Math.min(SESS_PAGE, list.length - page.length) });
      more.onclick = () => { sessShown += SESS_PAGE; renderSessions(); };
      box.append(more);
    }
    drawSessWin();
    if (!list.length && q) box.append(el("div", "empty-state", t("No session matches.")));
  }
  const dirs = (sessions?.dirs || []).join(" · ");
  // The list is every session the filters keep, drawn in pages, so the note
  // counts that list and not every session on the computer: a search that
  // matches one session says "1 session", not "1 of 2600", which read as if
  // the rest were behind a "Show more" that isn't there (yetone, #1019).
  // Nothing left to draw, the note is just the list's length, in words a
  // reader uses: one session is a session, not "1 sessions".
  const parts = [t("Totals count native sessions and gateway requests with a session ID")];
  if (sessDrawn !== null) {
    parts.push(sessDrawn < sessTotal
      ? t("showing {drawn} of {n}", { drawn: sessDrawn, n: sessTotal })
      : t(sessTotal === 1 ? "{n} session" : "{n} sessions", { n: sessTotal }));
  }
  if (dirs) parts.push(dirs);
  $("#sessNote").textContent = parts.join(" · ");
}

// sessSums adds up usage rows by one of their fields, the most tokens first
function sessSums(list, key) {
  const m = new Map();
  for (const r of list) {
    if (!r[key]) continue;
    const s = m.get(r[key]) || { v: r[key], n: 0, cost: 0, unpriced: 0 };
    s.n += r.input + r.output;
    s.cost += r.cost;
    if (!r.priced) s.unpriced++;
    m.set(r[key], s);
  }
  return [...m.values()].sort((a, b) => b.n - a.n);
}

// sessLevels grades values 0 (none) to 4 by the quartiles of those above 0,
// as a calendar of contributions does. Under eight such values a quartile
// is one value or none, so two days 2% apart could be two shades apart and
// one twice another the same (#1921): a few are graded by their share of the
// busiest instead.
function sessLevels(values) {
  const nz = values.filter((v) => v > 0).sort((a, b) => a - b);
  if (!nz.length) return () => 0;
  if (nz.length < 8) {
    const most = nz[nz.length - 1];
    return (v) => v <= 0 ? 0 : Math.min(4, Math.max(1, Math.ceil(4 * v / most - 1e-9)));
  }
  const q = (p) => nz[Math.min(nz.length - 1, Math.floor(p * nz.length))];
  const [a, b, c, top] = [q(0.25), q(0.5), q(0.75), nz[nz.length - 1]];
  return (v) => v <= 0 ? 0 : v >= top ? 4 : v <= a ? 1 : v <= b ? 2 : v <= c ? 3 : 4;
}
function sessLegend() {
  const l = el("span", "sess-legend");
  l.append(el("span", "", t("Less")));
  for (let i = 0; i <= 4; i++) l.append(el("i", "l" + i));
  l.append(el("span", "", t("More")));
  return l;
}
// the short names of the days of the week, Monday first
function sessWeekdays() {
  const loc = intlLang();
  return Array.from({ length: 7 }, (_, i) => new Date(2024, 0, 1 + i).toLocaleDateString(loc, { weekday: "short" }));
}
function sessCardHead(title) {
  const h = el("div", "sess-card-head");
  h.append(el("span", "label", t(title)));
  return h;
}
function sessSegs(opts, cur, choose) {
  const seg = el("div", "segs");
  for (const [id, name, off] of opts) {
    const b = el("button", "opt" + (id === cur ? " on" : ""), t(name));
    if (off) { b.disabled = true; b.title = off; }
    b.onclick = () => { if (id !== cur) choose(id); };
    seg.append(b);
  }
  return seg;
}

// renderSessChart draws the range's activity: day by day as bars up to a
// hundred days, as a calendar up to a year, week by week past that. It counts
// tokens (output on top of input, as on the Overview), output tokens alone,
// messages, sessions at work, cost or active time.
function renderSessChart(chart, st, used, ov, acts) {
  const perDay = ov.days, msgs = ov.messages;
  const first = sessDate(st.from), last = sessDate(st.to);
  const n = Math.round((last - first) / 864e5) + 1;
  chart.hidden = !(n >= 2);
  if (chart.hidden) { chart.dataset.drawn = ""; return; }
  const days = [], at = new Map();
  for (let i = 0, d = new Date(first); i < n; i++, d.setDate(d.getDate() + 1)) {
    const x = { day: new Date(d), input: 0, output: 0, cost: 0, unpriced: 0, sessions: perDay?.length === n ? perDay[i] : 0,
      messages: msgs?.length === n ? msgs[i] : 0, active: 0 };
    days.push(x);
    at.set(sessISO(d), x);
  }
  for (const r of used) {
    const x = at.get(r.date);
    if (!x) continue;
    x.input += r.input; x.output += r.output; x.cost += r.cost;
    if (!r.priced) x.unpriced++;
  }
  for (const a of acts || []) { const x = at.get(a.date); if (x) x.active += a.seconds; }
  const off = { sessions: perDay?.length === n ? "" : t("Still counting"), messages: msgs?.length === n ? "" : t("Still counting"), active: acts ? "" : t("not kept by model") };
  const metric = off[sessMetric] ? "tokens" : sessMetric;
  const value = (x) => metric === "cost" ? x.cost : metric === "sessions" ? x.sessions : metric === "messages" ? x.messages :
    metric === "active" ? x.active : metric === "output" ? x.output : x.input + x.output;
  const show = (v) => metric === "cost" ? "≈" + fmtCost({ cost: v }) : metric === "active" ? fmtDur(v) : fmtN(v);
  const tip = (x, when) => {
    const parts = [x.input + x.output ? t("{n} tokens", { n: fmtN(x.input + x.output) }) : "", x.cost && fmtCost(x) ? "≈" + fmtCost(x) : "",
      x.messages ? t(x.messages === 1 ? "{n} message" : "{n} messages", { n: fmtN(x.messages) }) : "",
      x.sessions ? t(x.sessions === 1 ? "{n} session" : "{n} sessions", { n: x.sessions }) : "", x.active ? t("{d} active", { d: fmtDur(x.active) }) : ""].filter(Boolean);
    return parts.length ? when + " · " + parts.join(" · ") : t("{when} · nothing", { when });
  };
  const shape = n <= 100 ? "day" : n <= 371 ? "calendar" : "week";
  // the page reads the sessions again every few seconds, and while an agent
  // is at work today's numbers change each time: the same days by the same
  // metric keep their bars, filled in again where they are, so the one under
  // the pointer — today's, as often as not — keeps its tooltip (#309)
  const drawn = [shape, metric, st.from, n, locale, ...Object.values(off).map(Boolean)].join("|");
  const same = chart.dataset.drawn === drawn;
  chart.dataset.drawn = drawn;
  chart.redraw = () => renderSessChart(chart, st, used, ov, acts); // the metrics kept draw what is in now

  if (same && shape === "calendar") {
    const lv = sessLevels(days.map(value));
    chart.querySelectorAll(".sess-cal > i").forEach((c, i) => {
      c.className = "l" + lv(value(days[i]));
      c.title = tip(days[i], sessDay(days[i].day));
    });
    chart.querySelector(".sess-cal-side").replaceWith(sessCalSide(days, value, show));
    chart.fitCal = () => sessCalFit(chart, days, value, tip);
    return;
  }
  chart.fitCal = null;
  if (shape === "calendar") {
    chart.replaceChildren();
    chart.classList.add("cal");
    drawHead();
    const wrap = el("div", "sess-cal-wrap");
    wrap.append(sessCalendar(days, value, tip), sessCalSide(days, value, show));
    chart.append(wrap);
    chart.querySelector(".sess-chart-head").append(sessLegend());
    chart.fitCal = () => sessCalFit(chart, days, value, tip);
    chart.fitCal();
    sessCalWidth.observe(chart);
    return;
  }

  // bars: a day each, or a week
  const step = shape === "week" ? 7 : 1;
  const buckets = [];
  for (let i = 0; i < n; i += step) {
    const b = { day: days[i].day, input: 0, output: 0, cost: 0, unpriced: 0, sessions: 0, messages: 0, active: 0 };
    for (const x of days.slice(i, i + step)) for (const k of ["input", "output", "cost", "unpriced", "sessions", "messages", "active"]) b[k] += x[k];
    buckets.push(b);
  }
  const peak = Math.max(metric === "cost" ? 0.001 : 1, ...buckets.map(value));
  const fill = (bar, b) => {
    const [top, low] = bar.children;
    if (metric === "tokens") {
      top.style.height = (100 * b.output / peak).toFixed(1) + "%";
      low.style.height = (100 * b.input / peak).toFixed(1) + "%";
    } else top.style.height = (100 * value(b) / peak).toFixed(1) + "%";
    const label = sessDay(b.day);
    bar.title = tip(b, step === 7 ? t("week of {label}", { label }) : label);
  };
  if (same) {
    chart.querySelector(".sess-chart-head .peak").textContent = show(peak);
    const bars = chart.querySelectorAll(".bars > .bar");
    buckets.forEach((b, i) => fill(bars[i], b));
    return;
  }
  chart.replaceChildren();
  chart.classList.remove("cal");
  drawHead().append(el("span", "peak", show(peak)));
  const bars = el("div", "bars");
  const labels = el("div", "labels");
  const k = buckets.length;
  const every = k <= 8 ? 1 : k <= 31 ? Math.ceil(k / 6) : Math.ceil(k / 5);
  buckets.forEach((b, i) => {
    const bar = el("div", "bar");
    if (metric === "tokens") bar.append(el("i", "out"), el("i", "in"));
    else bar.append(el("i", "out"));
    fill(bar, b);
    bars.append(bar);
    const label = sessDay(b.day);
    const end = i === k - 1 && (k - 1) % every >= every / 2;
    labels.append(el("span", "", i % every === 0 || end ? label : ""));
  });
  chart.append(bars, labels);
  fitChartLabels();

  function drawHead() {
    const head = el("div", "sess-chart-head");
    const seg = sessSegs(SESS_METRICS.map(([id, name]) => [id, name, off[id]]), metric, (id) => {
      sessMetric = id;
      try { localStorage.setItem("magpie.sessMetric", id); } catch {}
      chart.redraw();
    });
    head.append(el("span", "label", t(shape === "week" ? "By week" : shape === "day" ? "By day" : "Activity")), seg, el("span", "grow"));
    chart.append(head);
    slide(seg, "sessMetric");
    return head;
  }
}

// a week's column in the calendar, cell and gap: as wide as weeks are counted
// by, and as wide as one may grow to take what is left over
const SESS_WEEK = 20, SESS_WEEK_MAX = 24;

// sessCalFit lays the calendar across its card (John on Discord: 这个活跃度怎么
// 没有铺满全部宽度呢？): a range of a few months took a few hundred pixels of a
// wide card and left the rest empty. The weeks before the range come in as
// empty cells, GitHub's way, up to a year in all, and the cells grow a little
// to take what is left; a narrow card gets none and its cells shrink.
// It fits on the next frame: a calendar put again changes the card's height,
// which this would be told of in the same call, a ResizeObserver loop.
const sessCalWidth = new ResizeObserver((es) => {
  for (const { target: chart } of es) {
    if (!chart.fitFrame) chart.fitFrame = requestAnimationFrame(() => { chart.fitFrame = 0; chart.fitCal?.(); });
  }
});
function sessCalFit(chart, days, value, tip) {
  const wrap = chart.querySelector(".sess-cal-wrap"), cal = wrap?.querySelector(".sess-cal");
  if (!cal || !wrap.clientWidth) return;
  const ws = getComputedStyle(wrap), side = wrap.querySelector(".sess-cal-side");
  const wd = Math.max(0, ...[...cal.querySelectorAll(".wd")].map((l) => l.getBoundingClientRect().width));
  const room = wrap.clientWidth - wd - (ws.flexDirection === "row" ? side.getBoundingClientRect().width + (parseFloat(ws.columnGap) || 0) : 0);
  const weeks = Math.ceil(((days[0].day.getDay() + 6) % 7 + days.length) / 7);
  const pad = Math.max(0, Math.min(53, Math.floor(room / SESS_WEEK)) - weeks);
  if (String(pad) !== cal.dataset.pad) cal.replaceWith(sessCalendar(days, value, tip, pad));
}

// sessCalendar is the range as weeks of days, Monday on top, each day as
// dark as it is busy among the others, after pad empty weeks before it
function sessCalendar(days, value, tip, pad = 0) {
  const lv = sessLevels(days.map(value));
  const lead = (days[0].day.getDay() + 6) % 7 + 7 * pad;
  const weeks = Math.ceil((lead + days.length) / 7);
  const cal = el("div", "sess-cal");
  cal.dataset.pad = pad;
  cal.style.gridTemplateColumns = `auto repeat(${weeks}, minmax(0, 1fr))`;
  cal.style.maxWidth = `calc(2.6em + ${weeks * (pad ? SESS_WEEK_MAX : SESS_WEEK)}px)`;
  const names = sessWeekdays();
  for (const i of [0, 2, 4]) {
    const l = el("span", "wd", names[i]);
    l.style.gridArea = `${i + 2} / 1`;
    cal.append(l);
  }
  const loc = intlLang();
  let month = -1, labelAt = -9;
  // the days before the range, from the Monday it is laid out from: their
  // months named as the range's are, the days themselves left blank
  const before = Array.from({ length: pad ? lead : 0 }, (_, i) => {
    const d = new Date(days[0].day);
    d.setDate(d.getDate() - lead + i);
    return { day: d, before: true };
  });
  [...before, ...days].forEach((x, i) => {
    const k = (pad ? 0 : lead) + i, w = Math.floor(k / 7), wd = k % 7;
    if ((wd === 0 || i === 0) && x.day.getMonth() !== month) {
      month = x.day.getMonth();
      // a month mostly gone when the weeks before begin is left unnamed, so
      // as not to crowd out the next one's name
      if (w - labelAt >= 3 && !(x.before && x.day.getDate() > 14)) {
        const m = el("span", "mo", x.day.toLocaleDateString(loc, month === 0 && weeks > 20 ? { month: "short", year: "numeric" } : { month: "short" }));
        m.style.gridArea = `1 / ${w + 2}`;
        cal.append(m);
        labelAt = w;
      }
    }
    const c = x.before ? el("s") : el("i", "l" + lv(value(x)));
    c.style.gridArea = `${wd + 2} / ${w + 2}`;
    if (!x.before) c.title = tip(x, sessDay(x.day));
    cal.append(c);
  });
  return cal;
}

// beside the calendar: the days at work, the longest run of them, the busiest
function sessCalSide(days, value, show) {
  const side = el("div", "sess-cal-side");
  const fact = (label, v, sub) => {
    const f = el("div", "fact");
    f.append(el("b", "", v), el("span", "", label));
    if (sub) f.append(el("small", "", sub));
    side.append(f);
  };
  const busy = (x) => x.input + x.output || x.active || x.sessions;
  let run = 0, streak = 0, best = null;
  for (const x of days) {
    run = busy(x) ? run + 1 : 0;
    streak = Math.max(streak, run);
    if (value(x) > 0 && (!best || value(x) > value(best))) best = x;
  }
  fact(t("days at work"), `${days.filter(busy).length} / ${days.length}`);
  fact(t("longest streak"), t(streak === 1 ? "{n} day" : "{n} days", { n: streak }));
  if (best) fact(t("busiest day"), sessDay(best.day), show(value(best)));
  return side;
}

// renderSessHours lays the range's active time out by day of the week and
// hour of the day, in this computer's time zone
function renderSessHours(box, acts) {
  box.replaceChildren();
  const head = sessCardHead("By hour");
  const tz = Intl.DateTimeFormat().resolvedOptions().timeZone || "";
  head.append(el("span", "grow"), el("span", "tz", tz));
  box.append(head);
  if (!acts) return box.append(el("div", "sess-none", t("Active time isn't kept by model.")));
  const grid = Array.from({ length: 7 }, () => new Array(24).fill(0));
  let total = 0;
  for (const a of acts) {
    if (!a.hours) continue;
    const wd = (sessDate(a.date).getDay() + 6) % 7;
    a.hours.forEach((s, h) => { grid[wd][h] += s; total += s; });
  }
  if (!total) return box.append(el("div", "sess-none", t("No active time in this range.")));
  const lv = sessLevels(grid.flat());
  const names = sessWeekdays();
  const hh = (h) => String(h).padStart(2, "0") + ":00";
  const map = el("div", "sess-hours");
  let best = [0, 0];
  grid.forEach((row, wd) => {
    map.append(el("span", "wd", names[wd]));
    row.forEach((s, h) => {
      const c = el("i", "l" + lv(s));
      c.title = `${names[wd]} ${hh(h)} · ` + (s ? fmtDur(s) : t("nothing"));
      if (s > grid[best[0]][best[1]]) best = [wd, h];
      map.append(c);
    });
  });
  map.append(el("span", ""));
  for (let h = 0; h < 24; h++) map.append(el("span", "hr", h % 6 === 0 ? String(h) : ""));
  box.append(map);
  const foot = el("div", "sess-card-foot");
  foot.append(el("span", "", t("Busiest at {when}", { when: `${names[best[0]]} ${hh(best[1])}` })), el("span", "grow"), sessLegend());
  box.append(foot);
}

// renderSessTop lists the sessions that spent the most in the range, under
// the filters; a click opens one to its details, read whole from its files
function renderSessTop() {
  const box = $("#sessTop");
  const ov = sessOver || {};
  box.replaceChildren();
  box.classList.toggle("stale", sessOverAt !== sessOverQ());
  const head = sessCardHead("Top sessions");
  const seg = sessSegs(SESS_TOPS, sessTopBy, (id) => {
    sessTopBy = id;
    try { localStorage.setItem("magpie.sessTop", id); } catch {}
    renderSessTop();
  });
  head.append(el("span", "grow"), seg);
  box.append(head);
  slide(seg, "sessTop");
  const list = ov.top?.[sessTopBy] || [];
  const body = el("div", "sess-tops");
  if (!list.length) body.append(el("div", "sess-none", ov.top ? t("Nothing in this range.") : "…"));
  const icons = new Map((sessions?.sessions || []).map((s) => [s.app || s.agent, s.icon]));
  const names = sessStats?.agents || {};
  for (const s of list) {
    const open = sessTopOpen === s.key;
    const item = el("div", "sess-item" + (open ? " open" : ""));
    const r = el("div", "row sess sess-top");
    r.append(icon(icons.get(s.agent) || "generic"));
    const who = el("div", "who");
    // a session magpie saw only through the gateway (#2285: a Pi
    // subagent's, its file in a temp folder) has no folder and no prompt
    // unless gateway conversations are recorded: say so, not "(no prompt)"
    who.append(el("div", "name", s.title || t(s.gateway ? "(prompt not recorded)" : "(no prompt)")));
    const sub = el("div", "sub", [s.cwd ? baseName(s.cwd) : s.gateway ? t("Gateway session") : "", names[s.agent] || s.agent, s.models?.[0], ago(s.last)].filter(Boolean).join(" · "));
    sub.title = s.cwd || (s.gateway ? t("Seen only through the gateway: the agent kept no session file magpie can read. Turn on Record gateway conversations in Sessions to keep its prompts.") : "");
    who.append(sub);
    r.append(who);
    const fc = fmtCost({ cost: s.cost, unpriced: !s.priced });
    const v = sessTopBy === "cost" ? (fc ? "≈" + fc : "—") : sessTopBy === "active" ? fmtDur(s.active) : fmtN(s.input + s.output);
    r.append(el("div", "v", v));
    r.onclick = () => {
      if (window.getSelection()?.toString()) return;
      sessTopOpen = open ? "" : s.key;
      const had = sessFull.get(s.key);
      if (!open && (!had || had.error)) {
        sessFull.set(s.key, "…");
        api("sessions/one?key=" + encodeURIComponent(s.key)).then((full) => sessFull.set(s.key, full), (e) => sessFull.set(s.key, { error: e.message }))
          .then(() => { if (sessTopOpen === s.key && view === "usage" && usageTab === "sessions") renderSessTop(); });
      }
      renderSessTop();
    };
    item.append(r);
    if (open) {
      const full = sessFull.get(s.key);
      item.append(!full || full === "…" ? el("div", "sess-detail sess-wait", t("Reading the session…")) : full.error ? el("div", "sess-detail sess-wait", full.error) : sessionDetail(full));
    }
    body.append(item);
  }
  box.append(body);
}

// the ways a session's shape is told, and the one shown
const SESS_SHAPES = [["messages", "Messages"], ["minutes", "Length"], ["autonomy", "Tool calls"]];
let sessShapeBy = "messages";
try { const v = localStorage.getItem("magpie.sessShape"); if (SESS_SHAPES.some(([id]) => id === v)) sessShapeBy = v; } catch {}

// renderSessShape counts the range's sessions by how long they ran: by
// messages, by minutes at work, or by tool calls a prompt
function renderSessShape() {
  const box = $("#sessShape");
  const ov = sessOver || {};
  box.replaceChildren();
  box.classList.toggle("stale", sessOverAt !== sessOverQ());
  const sh = ov.shape?.[sessShapeBy];
  const head = sessCardHead("Session shape");
  const seg = sessSegs(SESS_SHAPES, sessShapeBy, (id) => {
    sessShapeBy = id;
    try { localStorage.setItem("magpie.sessShape", id); } catch {}
    renderSessShape();
  });
  head.append(seg, el("span", "grow"), el("span", "tz", sh ? t(sh.total === 1 ? "{n} session" : "{n} sessions", { n: fmtN(sh.total) }) : ""));
  box.append(head);
  slide(seg, "sessShape");
  if (!sh?.total) return box.append(el("div", "sess-none", ov.shape ? t("Nothing in this range.") : "…"));
  const label = (i) => {
    const lo = sh.edges[i], hi = sh.edges[i + 1];
    if (sessShapeBy === "autonomy" && lo === 0) return "<1";
    const r = hi == null ? lo + "+" : hi - 1 === lo ? String(lo) : `${lo}–${hi - 1}`;
    return sessShapeBy === "minutes" ? t("{r}m", { r }) : r;
  };
  const what = { messages: "{r} messages", minutes: "{r} minutes at work", autonomy: "{r} tool calls a prompt" }[sessShapeBy];
  const peak = Math.max(1, ...sh.counts);
  const bars = el("div", "sess-shape");
  sh.counts.forEach((c, i) => {
    const col = el("div", "col");
    const pct = Math.round(100 * c / sh.total);
    col.title = t(what, { r: label(i) }) + " · " + t(c === 1 ? "{n} session" : "{n} sessions", { n: fmtN(c) }) + ` (${pct}%)`;
    // a bar as tall as its share of the busiest bin, on a baseline; an
    // empty bin a stub, so no grey column reads as a bar of its own
    const plot = el("div", "plot");
    const fill = el("i", c ? "" : "none");
    fill.style.height = c ? `max(4px, calc((100% - 20px) * ${(c / peak).toFixed(3)}))` : "";
    plot.append(el("b", c ? "" : "zero", fmtN(c)), fill);
    // the busiest bin in full, when one is busiest
    col.classList.toggle("peak", c === peak && c > 0 && sh.counts.filter((n) => n === peak).length === 1);
    col.append(plot, el("span", "", label(i)));
    bars.append(col);
  });
  box.append(bars);
  // what the two axes are, said plainly
  const axis = { messages: "messages in a session, prompts and replies", minutes: "minutes a session was at work", autonomy: "tool calls the agent made on its own for each prompt" }[sessShapeBy];
  const foot = el("div", "sess-card-foot");
  foot.append(el("span", "", t("Across: {axis} · Height: sessions", { axis: t(axis) })));
  box.append(foot);
}

// the colours of the kinds of tool, as the calls are told apart
const TOOL_CATS = { Bash: "#e0823d", Edit: "#4f8cf0", Read: "#2fb087", Write: "#9b6cf0", Grep: "#e0608f", Glob: "#d4a72c", Task: "#35a9c7", Tool: "#7c83f2", Other: "#9aa0a8" };
const toolColor = (c) => TOOL_CATS[c] || TOOL_CATS.Other;
// a kind's name, as its tools are named, "Other" aside
const toolKind = (c) => c === "Other" ? t("Other") : c;
function toolDot(c) {
  const d = el("i", "dot");
  d.style.background = toolColor(c);
  return d;
}

// renderSessTools is what the sessions called their tools for: the most
// called, by kind, and week by week
function renderSessTools() {
  const box = $("#sessTools");
  const tu = sessOver?.tools;
  box.replaceChildren();
  box.classList.toggle("stale", sessOverAt !== sessOverQ());
  const head = sessCardHead("Tool use");
  head.append(el("span", "grow"));
  if (tu?.calls) head.append(el("span", "tz", t("{n} calls", { n: fmtN(tu.calls) }) + " · " + t(tu.sessions === 1 ? "{n} session" : "{n} sessions", { n: fmtN(tu.sessions) })));
  box.append(head);
  if (!tu?.calls) return box.append(el("div", "sess-none", tu ? t("No tool calls in this range.") : "…"));
  const cols = el("div", "sess-tools-cols");

  // the most called, each with its kind's dot, calls, sessions and share
  const top = el("div", "sess-bars tools");
  const peak = Math.max(1, ...tu.top.map((x) => x.calls));
  for (const x of tu.top) {
    const r = el("div", "sess-bar tool");
    r.title = `${x.name} · ${toolKind(x.category)}`;
    const n = el("span", "n");
    n.append(toolDot(x.category), el("span", "", x.name));
    const track = el("span", "track");
    const fill = el("i");
    fill.style.width = Math.max(1.5, 100 * x.calls / peak).toFixed(1) + "%";
    fill.style.background = toolColor(x.category);
    track.append(fill);
    r.append(n, track, el("span", "v", fmtN(x.calls)), el("span", "s", t(x.sessions === 1 ? "{n} session" : "{n} sessions", { n: fmtN(x.sessions) })),
      el("span", "p", Math.round(100 * x.calls / tu.calls) + "%"));
    top.append(r);
  }
  cols.append(top);
  queueMicrotask(() => sessLineUp(top));

  const side = el("div", "sess-tools-side");
  // by kind: one bar of every call, and each kind's count
  const mix = el("div", "sess-mix");
  const kinds = el("div", "sess-kinds");
  for (const c of tu.categories) {
    const seg = el("i");
    seg.style.flexGrow = c.calls;
    seg.style.background = toolColor(c.name);
    seg.title = `${toolKind(c.name)} · ${t("{n} calls", { n: fmtN(c.calls) })} (${Math.round(100 * c.calls / tu.calls)}%)`;
    mix.append(seg);
    const k = el("span", "kind");
    k.title = seg.title;
    k.append(toolDot(c.name), el("span", "", toolKind(c.name)), el("b", "", fmtN(c.calls)));
    kinds.append(k);
  }
  side.append(mix, kinds);

  // week by week, the last sixteen, each kind stacked
  const weeks = tu.weeks.slice(-16);
  if (weeks.length > 1) {
    side.append(el("div", "sess-sub", t("By week")));
    const order = tu.categories.map((c) => c.name);
    const total = (w) => Object.values(w.calls).reduce((a, b) => a + b, 0);
    const wpeak = Math.max(1, ...weeks.map(total));
    const bars = el("div", "sess-weeks");
    for (const w of weeks) {
      const bar = el("div", "bar");
      const n = total(w);
      bar.title = t("week of {label}", { label: sessDay(sessDate(w.start)) }) + " · " + t("{n} calls", { n: fmtN(n) });
      const stack = el("div", "stack");
      stack.style.height = (n ? Math.max(2, 100 * n / wpeak) : 0).toFixed(1) + "%";
      for (const c of order) {
        if (!w.calls[c]) continue;
        const part = el("i");
        part.style.flexGrow = w.calls[c];
        part.style.background = toolColor(c);
        stack.append(part);
      }
      bar.append(stack);
      bars.append(bar);
    }
    const labels = el("div", "sess-weeks-labels");
    labels.append(el("span", "", sessDay(sessDate(weeks[0].start))), el("span", "", sessDay(sessDate(weeks[weeks.length - 1].start))));
    side.append(bars, labels);
  }
  cols.append(side);
  box.append(cols);
}

// renderSessSkills lists the skills the sessions called up, the most first
function renderSessSkills() {
  const box = $("#sessSkills");
  const su = sessOver?.skills;
  box.replaceChildren();
  box.classList.toggle("stale", sessOverAt !== sessOverQ());
  const head = sessCardHead("Top skills");
  head.append(el("span", "grow"));
  if (su?.calls) head.append(el("span", "tz", t("{n} calls", { n: fmtN(su.calls) }) + " · " + t(su.count === 1 ? "{n} skill" : "{n} skills", { n: fmtN(su.count) })));
  box.append(head);
  if (!su?.calls) return box.append(el("div", "sess-none", su ? t("No skill was called up in this range.") : "…"));
  const names = sessStats?.agents || {};
  const peak = Math.max(1, ...su.top.map((x) => x.calls));
  const body = el("div", "sess-skills");
  for (const x of su.top) {
    const r = el("div", "sess-skill");
    const line = el("div", "line");
    const track = el("span", "track");
    const fill = el("i");
    fill.style.width = Math.max(1.5, 100 * x.calls / peak).toFixed(1) + "%";
    track.append(fill);
    line.append(el("span", "n", x.name), track, el("span", "v", fmtN(x.calls)));
    const agents = Object.entries(x.agents || {}).sort((a, b) => b[1] - a[1]);
    const share = agents.map(([a, c]) => `${names[a] || a} ${Math.round(100 * c / x.calls)}%`).join(" · ");
    const where = (x.projects || []).map((p) => baseName(p.name)).join(", ");
    const sub = el("div", "sub", [t(x.sessions === 1 ? "{n} session" : "{n} sessions", { n: fmtN(x.sessions) }),
      x.last ? t("last {when}", { when: sessDay(sessDate(x.last)) }) : "", share, where].filter(Boolean).join(" · "));
    sub.title = (x.projects || []).map((p) => `${p.name} · ${t("{n} calls", { n: fmtN(p.calls) })}`).join("\n");
    r.append(line, sub);
    body.append(r);
  }
  if (su.count > su.top.length) body.append(el("div", "sess-more", t("+{n} more", { n: su.count - su.top.length })));
  box.append(body);
  sessLineUp(body);
}

// sessLineUp gives every row of a card of bars the columns of the widest:
// each row is a grid of its own (#3955), so each column's width is read
// with the rows at their natural width and set on the card as --sb<i>. The
// widths don't change with the window's, so a card is measured once, when
// it is first shown
const sessSeen = new ResizeObserver((es) => es.forEach((e) => { if (e.contentRect.width) { sessSeen.unobserve(e.target); sessLineUp(e.target); } }));
function sessLineUp(box) {
  if (!box.isConnected) return;
  if (!box.offsetWidth) return sessSeen.observe(box);
  const rows = [...box.querySelectorAll(box.classList.contains("sess-skills") ? ":scope > .sess-skill > .line" : ":scope > .sess-bar")];
  for (const p of [...box.style]) if (p.startsWith("--sb")) box.style.removeProperty(p);
  box.classList.add("fit");
  const w = [];
  for (const r of rows) [...r.children].forEach((c, i) => { w[i] = Math.max(w[i] || 0, c.getBoundingClientRect().width); });
  box.classList.remove("fit");
  w.forEach((x, i) => box.style.setProperty("--sb" + i, Math.ceil(x) + "px"));
}

// sessBars is a card of folders or models as bars of the tokens each took;
// a click shows that one alone, and a click on it again every one
const SESS_BARS = 6;
function sessBars(box, title, items, cur, choose, name) {
  box.replaceChildren();
  box.append(sessCardHead(title));
  const body = el("div", "sess-bars");
  let shown = items.slice(0, SESS_BARS);
  const picked = cur && items.find((x) => x.v === cur);
  if (picked && !shown.includes(picked)) shown = [...shown.slice(0, SESS_BARS - 1), picked];
  const peak = Math.max(1, ...items.map((x) => x.n));
  for (const x of shown) {
    const r = el("button", "sess-bar" + (x.v === cur ? " on" : ""));
    r.type = "button";
    r.title = [name(x.v) !== x.v ? x.v : "", x.v === cur ? t("Click again to show every one") : t("Click to show only this")].filter(Boolean).join("\n");
    const track = el("span", "track");
    const fill = el("i");
    fill.style.width = Math.max(1.5, 100 * x.n / peak).toFixed(1) + "%";
    track.append(fill);
    const fc = x.cost ? fmtCost(x) : "";
    r.append(el("span", "n", name(x.v)), track, el("span", "v", fmtN(x.n)), el("span", "c", fc ? "≈" + fc : ""));
    r.onclick = () => choose(x.v === cur ? "" : x.v);
    body.append(r);
  }
  if (!items.length) body.append(el("div", "sess-none", t("Nothing in this range.")));
  if (items.length > shown.length) body.append(el("div", "sess-more", t("+{n} more", { n: items.length - shown.length })));
  box.append(body);
  sessLineUp(body);
}

// sessSpent is a session's tokens and cost, as the two right-hand columns
// of its row: the Usage page's list and the Sessions page's (#752)
function sessSpent(s) {
  const tokens = sessTokens(s);
  const num = el("div", "num" + (tokens ? "" : " none"));
  num.append(el("b", "", tokens ? fmtN(tokens) : "—"));
  if (tokens) num.append(el("small", "", t("{a} in · {b} out", { a: fmtN(s.input), b: fmtN(s.output) }) + (s.cache_read ? " · " + t("{n} cached", { n: fmtN(s.cache_read) }) : "")));
  const sc = sessCost(s);
  const cost = el("div", "cost" + (sc === "—" ? " none" : ""), sc);
  if (sc === "—") cost.title = t("No known price for {models}", { models: sessModelNames(s.models.map((m) => m.model)) || "—" });
  else if (s.unpriced) cost.title = t("Not counted: {models}, with no known price", { models: sessModelNames(s.models.filter((m) => !m.priced).map((m) => m.model)) });
  return [num, cost];
}

// A row of the Usage page's list: what the session spent. It opens on the
// Sessions page, where it is resumed, read in full and deleted (#752: the
// two lists were one done twice, each lacking half).
// A row opens its session on the Sessions page. With that page switched off
// (Plugins › Built-in) there is nowhere to open it, so the row unfolds the
// session's details in place, as a top session's do, instead of looking like
// a link and doing nothing when clicked (#2311, betacatZ).
function sessionItem(s) {
  const item = el("div", "sess-item");
  item.sess = s;
  const r = el("div", "row sess sess-link");
  const key = s.agent + ":" + s.id;
  const here = featuresOff.has("sessions");
  const unfolded = here && sessListOpen === key;
  r.tabIndex = 0;
  if (here) {
    r.setAttribute("role", "button");
    r.setAttribute("aria-expanded", String(unfolded));
  } else {
    r.setAttribute("role", "link");
    r.title = t("Open in Sessions");
  }
  r.append(icon(s.icon || "generic"));
  const who = el("div", "who");
  who.append(el("div", "name", s.title || t("(no prompt)")));
  const sub = el("div", "sub", [s.cwd ? baseName(s.cwd) : "", sessModelsText(s), ago(s.last)].filter(Boolean).join(" · "));
  sub.title = [s.cwd, ...(s.via || []).map(viaText)].filter(Boolean).join("\n");
  if (s.wsl) sub.prepend(wslBadge(s), " ");
  who.append(sub);
  r.append(who, ...sessSpent(s));
  const go = el("span", "sess-go");
  go.append(svg(here ? CHEV : CHEV_R, 12, 1.6));
  if (unfolded) go.classList.add("up");
  r.append(go);
  const open = (e) => {
    if (window.getSelection()?.toString()) return;
    if (!featuresOff.has("sessions")) return magpie.call("sessions", "reveal", s, e);
    // Sessions is switched off: there is no page to open it on
    sessListOpen = sessListOpen === key ? "" : key;
    // one open at a time: the one that was folds
    for (const o of item.parentElement?.querySelectorAll(":scope > .sess-item.open") || []) if (o !== item) o.replaceWith(sessionItem(o.sess));
    const next = sessionItem(s);
    item.replaceWith(next);
    next.querySelector(".row.sess").focus({ preventScroll: true });
  };
  r.onclick = open;
  r.onkeydown = (e) => { if (e.key === "Enter" || e.key === " ") { e.preventDefault(); open(e); } };
  item.append(r);
  if (unfolded) {
    item.classList.add("open");
    item.append(sessionDetail(s));
  }
  return item;
}

function sessionDetail(s) {
  const d = el("div", "sess-detail");
  const line = (label, value, extra) => {
    const l = el("div", "sess-line");
    l.append(el("span", "k", label));
    const v = el("span", "v", value);
    l.append(v);
    if (extra) l.append(extra);
    d.append(l);
  };
  line(t("Time"), stamp(s.start) + " – " + stamp(s.last));
  if (s.wsl) line("WSL", s.wsl);
  if (s.cwd) line(t("Folder"), s.cwd);
  line(t("Session ID"), s.id, copyBtn(s.id, t("Session id")));
  if (s.resume) {
    const code = el("code", "", s.resume);
    const l = el("div", "sess-line");
    l.append(el("span", "k", t("Resume")), code, copyBtn(s.resume, t("Resume command")));
    d.append(l);
  }
  sessUsageDetail(d, s, line);
  if (s.path) line(t("File"), s.path);
  return d;
}

// All sessions: the Sessions page, on the agent picked here if one is
$("#sessAll").onclick = (e) => magpie.call("sessions", "reveal", sessAgent === "all" ? {} : { agent: sessAgent }, e);
$("#sessQ").oninput = (e) => { sessQuery = e.target.value; if (sessions) renderSessions(); };
$("#sessQ").onkeydown = (e) => { if (e.key === "Escape" && e.target.value) { e.stopPropagation(); e.target.value = ""; sessQuery = ""; if (sessions) renderSessions(); } };
// scrolled, resized or come into sight: the rows now near it drawn (sessWin)
$("#view-usage").addEventListener("scroll", sessWinSoon, { passive: true });
// the view too: a taller window shows more rows, the list keeping its size
const sessWinRO = new ResizeObserver(sessWinSoon);
sessWinRO.observe($("#sessList"));
sessWinRO.observe($("#view-usage"));

// ---------- settings ----------
//
// Three choices (palette, language, what the tray icon opens) and the facts
// people come looking for:
// the version, where magpie keeps its files, the gateway's address.

// The Usage page reads its numbers again while it is looked at, as often as
// the reader says — off, or every 5 s to a minute (a request through the gateway
// shows within that; the subscriptions' windows each minute at most, the vendors'
// answers being cached behind them, and the sessions each 15 s) — redrawn only
// on a change. The button beside it reads them now.
const USAGE_EVERY = [[0, "Off"], [5, "5 s"], [10, "10 s"], [30, "30 s"], [60, "1 min"]];
let usageEvery = 5; // seconds; 0 is off
try {
  const v = localStorage.getItem("magpie.usageEvery");
  if (USAGE_EVERY.some(([n]) => String(n) === v)) usageEvery = Number(v);
} catch {}
let usageLast = 0, usageReadAt = 0, sessionsAt = 0, quotasAsked = 0;

function renderUsageEvery() {
  const cur = USAGE_EVERY.find(([n]) => n === usageEvery);
  const b = $("#usageEvery");
  b.replaceChildren(el("span", "", t(cur[1])), svg(CHEV, 11, 1.6));
  b.classList.toggle("live", usageEvery > 0); // a phone's dot: it reads again by itself
  b.title = t("Refresh every");
  b.onclick = (e) => {
    e.stopPropagation();
    if (b.classList.contains("open")) return closeProtoMenu();
    openProtoMenu(b, USAGE_EVERY.map(([n, name]) => ({ v: String(n), name: t(name), note: "" })), String(usageEvery), (v) => {
      usageEvery = Number(v);
      try { localStorage.setItem("magpie.usageEvery", v); } catch {}
      usageLast = performance.now();
      renderUsageEvery();
    }, "Refresh every", "sess-menu");
  };
  const r = $("#usageReload");
  // on the Overview it reads the allowances again too (#486: they had a
  // Refresh of their own beside it)
  const what = usageTab === "usage" ? t("Refresh now, the allowances too; a Claude account's is read by running Claude Code's own /usage") : t("Refresh now");
  r.title = usageReadAt ? what + " · " + t("Updated {time}", { time: new Date(usageReadAt).toLocaleTimeString(intlLang(), { hour12: false }) }) : what;
  r.setAttribute("aria-label", t("Refresh now"));
  r.onclick = async () => {
    r.classList.add("busy");
    try { await refreshUsage(true); } finally { r.classList.remove("busy"); r.blur(); }
  };
}

// refreshUsage reads what the tab shown draws; now is the reader asking, which
// reads the page it is on too, and the sessions and the allowances.
// A read that outlives its interval must not have another started behind it:
// one is in flight at a time, and a read asked for while one is (the timer, or
// the reader's button, which may not be swallowed) is served when it is done,
// the reader's own if either asked for it. The promise covers that second read
// too, so the button turns while the reader's own is still to come.
let usageFlight = null, usageQueued = false, usageQueuedNow = false;
// usageDrawn: the tab shown has its figures on the page already, which a
// quiet read (refreshUsage) only replaces when they changed
function usageDrawn() {
  if (usageTab === "sessions") return !!(sessions && sessStats);
  if (usageTab === "requests") return !!ledger;
  if (usageTab === "context") return true; // loadContext keeps what it drew when nothing changed
  return !!usage && !$("#view-usage").classList.contains("loading");
}
function refreshUsage(now = false) {
  usageLast = performance.now();
  if (usageFlight) {
    usageQueued = true;
    usageQueuedNow = usageQueuedNow || now;
    return usageFlight; // this promise includes the queued read
  }
  const run = async (want) => {
    try {
      if (usageTab === "sessions") {
        if (sessions && (want || performance.now() - sessionsAt > 15e3)) { sessionsAt = performance.now(); await loadSessions(); }
      } else if (usageTab === "requests") {
        // the newest page takes the requests as they come; an older one stays put
        if (ledger && (want || !ledOffset)) await loadLedger(true);
      } else if (usageTab === "context") {
        await window.loadContext?.();
      } else {
        // the reader asking reads the allowances afresh, a Claude account's by
        // running Claude Code's own /usage (the backend runs it at most once in 30s)
        let q = null;
        if (want) { quotasAsked = performance.now(); q = loadQuotas("all"); }
        else if (usage && performance.now() - quotasAsked > 60e3) { quotasAsked = performance.now(); loadQuotas(); }
        if (usage) {
          const p = period, k = usageKey(), read = ++usageRead;
          const srcQ = typeof usageSourceQ === "function" ? usageSourceQ() : "";
          const u = await api("usage?period=" + encodeURIComponent(p) + srcQ + usageZoneQ());
          if (read === usageRead && view === "usage" && usageTab === "usage" && k === usageKey()) {
            usageFor = k;
            if (JSON.stringify(u) !== JSON.stringify(usage)) { usage = u; renderUsage(); }
            // this read claimed the newest one: a pick it superseded had put the
            // skeleton up, and the figures on hand are what ends it
            else if ($("#view-usage").classList.contains("loading")) renderUsage();
          }
        }
        await q;
      }
      usageReadAt = Date.now();
      renderUsageEvery();
    } catch {}
  };
  const flight = Promise.resolve().then(() => run(now)).then(() => {
    if (usageFlight !== flight) return;
    usageFlight = null;
    if (!usageQueued) return;
    const want = usageQueuedNow;
    usageQueued = usageQueuedNow = false;
    // one more read, the reader's own if either asked for it
    return refreshUsage(want);
  });
  usageFlight = flight;
  usageReading(flight, $("#usageReload"));
  return flight;
}
renderUsageEvery();
// the refresh is looked at each second only while the page is in sight: a
// look with nothing to do wakes the web content process all the same
// (#3185), so out of sight there is none until it is shown again
let usageSecond = 0;
function usageTicks() {
  if ($("#view-usage").hidden || document.hidden) { clearInterval(usageSecond); usageSecond = 0; return; }
  usageSecond ||= setInterval(() => {
    if ($("#view-usage").hidden || document.hidden) return usageTicks();
    if (!usageEvery || view !== "usage" || document.querySelector(".pop:not([hidden])")) return;
    if (performance.now() - usageLast >= usageEvery * 1000) refreshUsage();
  }, 1000);
}
new MutationObserver(usageTicks).observe($("#view-usage"), { attributes: true, attributeFilter: ["hidden"] });
document.addEventListener("visibilitychange", usageTicks);
window.addEventListener("focus", usageTicks);
usageTicks();
// opened from the tray panel's Usage tab: on the Requests of one provider or agent
if (mode === "window" && params.get("view") === "usage") {
  // An explicit destination takes precedence over the remembered tab.
  const tab = params.get("tab");
  if (tab === "requests" || tab === "usage") usageTab = tab;
  // a total in the menu bar opens the Overview at its period
  const per = params.get("period");
  if (PERIODS.some(([id]) => id === per)) period = per;
  quotaFocus = usageTab === "usage" ? (params.get("card") || params.get("provider") || "") : "";
  usagePeek = quotaFocus;
  quotaFocusUntil = performance.now() + 5000;
  ledProvider = params.get("provider") || "";
  ledAgent = params.get("agent") || "";
  ledPurpose = params.get("purpose") || "";
  ledComputer = params.get("computer") || "";
  const v = params.get("via") || "";
  ledVia = v === "through" || v === "direct" || v === "reported" ? v : "";
  // a way in, not the reader's pick: they go once the Requests are left
  for (const [k, x] of [["provider", ledProvider], ["agent", ledAgent], ["purpose", ledPurpose], ["computer", ledComputer], ["via", ledVia]]) if (x) ledLent.add(k);
  const u = new URL(location.href);
  for (const k of ["tab", "provider", "agent", "computer", "card", "purpose", "via", "period"]) u.searchParams.delete(k);
  history.replaceState(null, "", u);
}

// ---- the requests tab's summary card ---------------------------------------
// The sources and the sum are one card at the top of the list; the trend
// chart and the heatmap open under them, in the same card. How it was left
// is kept with the page's other folds (localStorage), and the fold is always
// there: what it opens may still be reading.
const LED_TREND_KEY = "magpie.ledSumOpen";
let ledTrendOpen = false;
try { ledTrendOpen = localStorage.getItem(LED_TREND_KEY) === "1"; } catch {}
let ledTrendWired = false, ledTrendFrame = 0;
// updateLedSum keeps #ledSum concise with the dashboard always expanded:
// - When source pills (#ledVia) are hidden: shows request count + cost + alerts.
// - When source pills are shown: only shows served-model mismatch warnings so
//   nothing duplicates the 4 KPI cards directly underneath.
function updateLedSum(l) {
  const sumEl = $("#ledSum");
  if (!sumEl) return;
  if (!l) {
    sumEl.replaceChildren();
    sumEl.hidden = false;
    return;
  }
  const via = $("#ledVia");
  const viaShown = !!(via && !via.hidden);
  const parts = [];
  const push = (node) => {
    if (parts.length) parts.push(" · ");
    parts.push(node);
  };
  const calls = l.calls ?? l.total;
  const c = fmtCost(l);
  if (!viaShown) {
    push(t(calls === 1 ? "{n} request" : "{n} requests", { n: ledNum(calls) }));
    if (l.total) {
      if (c) push(el("b", "led-sum-cost", "≈" + c));
      if (l.errors) push(el("span", "led-sum-bad", t("{n} failed", { n: ledNum(l.errors) })));
      if (l.retried) push(t("{n} answered on a retry", { n: ledNum(l.retried) }));
    }
  }
  if (l.total && l.swaps) {
    push(el("span", "mis", t(l.swaps === 1 ? "{n} served-model mismatch" : "{n} served-model mismatches", { n: ledNum(l.swaps) })));
  }
  sumEl.replaceChildren(...parts);
  sumEl.hidden = viaShown && !parts.length;
}

// syncLedTrend: always show the dashboard & heatmap body whenever either has
// content (no fold toggle), and re-measure charts once visible.
function syncLedTrend() {
  const body = $("#ledTrendBody");
  if (!body) return;
  const dash = $("#ledDash"), heat = $("#ledHeat");
  const any = !!dash && !dash.hidden || !!heat && !heat.hidden;
  const wasHidden = body.hidden;
  body.hidden = !any;
  updateLedSum(ledger);
  if (wasHidden && !body.hidden && !ledTrendFrame) {
    ledTrendFrame = requestAnimationFrame(() => {
      ledTrendFrame = 0;
      if (ledger && usageTab === "requests" && view === "usage" && !$("#ledDash").hidden) {
        drawLedColumns($("#ledChart"), ledger, ledSplit, ledMetric, false);
        ledRankEdges($("#ledRank"));
      }
      ledHeatKeepEnd();
      ledHScroll();
    });
  }
}
function wireLedTrend() {
  if (ledTrendWired) return;
  ledTrendWired = true;
  const obs = new MutationObserver(syncLedTrend);
  for (const n of [$("#ledDash"), $("#ledHeat")]) if (n) obs.observe(n, { attributes: true, attributeFilter: ["hidden"] });
  syncLedTrend();
}
wireLedTrend();
const renderLedgerShown = renderLedger;
renderLedger = function (quiet) {
  renderLedgerShown(quiet);
  wireLedTrend();
  syncLedTrend();
};

// ---- the allowances' rings --------------------------------------------------
// A folded account says each pool with one small ring instead of a row of
// bars: the 7-day window outside, the 5-hour one inside it (one ring for a
// pool with one window), the fill in the bar's own colours. An opened
// account keeps the source's bars: they weigh less on the eye than big rings
// and read the same in any column's width.
function rgIsShort(name) {
  const short = t("5 hours");
  return name === short || /(^|\D)5\s*(hours?|小时|小時|時間|Stunden?|heures?|horas?|ore|uur|timmar|timers?)/i.test(name);
}
// a bar's colours as the stylesheet gives them (app.css .quota.low / .eta,
// .quota-track.full), or one set on the bar itself: read off its classes, so
// drawing the rings asks the page for no style and lays nothing out
function rgFill(q, track, fill) {
  if (fill?.style.background || fill?.style.backgroundColor) return fill.style.backgroundColor || fill.style.background;
  if (q.classList.contains("low")) return "var(--red)";
  if (q.classList.contains("eta") || track?.classList.contains("full")) return "var(--amber)";
  return "";
}
function rgExtractMeta(q) {
  const r = q.querySelector(".quota-reset");
  const etaEl = q.querySelector(".quota-eta");
  let resetShort = "", paceText = "", routedText = "", holdsText = "";
  if (r) {
    const spans = [...r.children];
    const baseParts = [];
    for (const ch of spans) {
      const txt = ch.textContent.trim();
      if (!txt) continue;
      if (ch.classList.contains("quota-pace")) paceText = txt;
      else if (ch.classList.contains("quota-holds-routed")) routedText = txt;
      else if (ch.classList.contains("quota-holds") || ch.classList.contains("quota-holds-why")) holdsText = txt;
      else baseParts.push(txt.replace(/\s*·\s*$/, ""));
    }
    resetShort = baseParts.join(" · ");
  }
  const etaText = etaEl?.textContent.trim() || "";
  const fullReset = r?.textContent.trim() || "";
  // Short clock/date for compact Antigravity pair rows ("15:29" / "12/13" / "12月15日" / "15. Dez.")
  const mTime = resetShort.match(/\b(\d{1,2}:\d{2})\b/);
  const mDate = resetShort.match(/(\d{1,2}月\d{1,2}日|\d{1,2}\/\d{1,2}|\d{1,2}\.\s*[A-ZÄÖÜa-zäöü]{3}\.?|[A-Z][a-z]{2}\s+\d{1,2})/);
  const inlineReset = mDate ? mDate[1] : (mTime ? mTime[1] : "");
  const expired = /past|已过|已過|過去|vergangen|ended|已结束|已結束|終了|beendet/i.test(fullReset);
  return { resetShort, inlineReset, paceText, routedText, holdsText, etaText, fullReset, expired };
}
function rgItem(q) {
  const track = q.querySelector(".quota-track");
  const fill = track?.querySelector("i");
  const tick = q.querySelector(".quota-tick");
  const name = q.querySelector(".quota-name")?.textContent.trim() || "";
  const n = q.querySelector(".quota-n");
  const unlimited = q.dataset.unlimited === "1";
  let v = null;
  const bar = fill?.style.width ? parseFloat(fill.style.width) : NaN;
  if (track && track.style.visibility !== "hidden" && Number.isFinite(bar)) v = bar;
  else if (!unlimited) {
    const m = (n?.textContent || "").match(/(\d+(?:\.\d+)?)\s*%/);
    if (m) v = parseFloat(m[1]);
  }
  const used = q.dataset.used != null ? parseFloat(q.dataset.used) : null;
  const meta = rgExtractMeta(q);
  const hidePace = typeof cardHide !== "undefined" && cardHide.includes("pace");
  return {
    q, name, v, used, unlimited,
    low: q.classList.contains("low"),
    eta: q.classList.contains("eta"),
    warn: !q.classList.contains("low") && (q.classList.contains("eta") || (used != null && used >= 75)),
    full: !!(quotaLeft && used === 0),
    tick: !hidePace && tick ? parseFloat(tick.style.left) : null,
    ca: rgFill(q, track, fill),
    tr: track?.style.backgroundColor || "",
    meta,
  };
}
// the windows in pools: a 5-hour window is the inner ring (b) of the 7-day
// window (a) for concentric SVG rings, while `order` preserves natural
// display order (5 hours left, 7 days right) matching the aggregate strip.
// Windows pair only within one pool: a pool read without its 5 hours (a
// used-up Gemini week) must not take the next pool's 5 hours, or the pair
// is filed under that pool and the first pool's cell reads empty.
function rgPools(items) {
  const pools = [];
  for (const it of items) {
    const last = pools.at(-1);
    const same = !!last && rgSplit(last.order[0].name).pool === rgSplit(it.name).pool;
    if (rgIsShort(it.name)) {
      if (same && last.a && !last.b) { last.b = it; last.order.push(it); }
      else pools.push({ a: null, b: it, order: [it] });
    } else if (same && !last.a && last.b) { last.a = it; last.order.push(it); }
    else pools.push({ a: it, b: null, order: [it] });
  }
  for (const p of pools) {
    if (!p.a && p.b) { p.a = p.b; p.b = null; }
    if (p.order.length === 2 && !rgIsShort(p.order[0].name) && rgIsShort(p.order[1].name)) {
      p.order.reverse();
    }
  }
  return pools;
}
function rgRingColor(it) {
  if (it.ca) return it.ca;
  if (it.low) return "var(--red)";
  if (it.eta || it.warn) return "var(--amber)";
  return "var(--accent)";
}
// Crisp SVG ring (single or concentric dual ring) with clean radial pace tick
function rgSvgRing(p, size = 28) {
  const o = p.a;
  const wrap = el("span", "rg-svg-wrap");
  if (!o) return wrap;
  const cx = size / 2, cy = size / 2;
  const dual = !!p.b;
  const rO = dual ? size * 0.405 : size * 0.38;
  const swO = dual ? 2.6 : 3.0;
  const g = sv("svg", { width: String(size), height: String(size), viewBox: `0 0 ${size} ${size}`, class: "rg-svg", "aria-hidden": "true" });
  const addArc = (it, r, sw) => {
    const pct = it.v == null ? 0 : Math.min(100, Math.max(0, it.v));
    const c = 2 * Math.PI * r;
    g.append(sv("circle", { cx: cx.toFixed(1), cy: cy.toFixed(1), r: r.toFixed(2), fill: "none", stroke: it.tr || "var(--pill)", "stroke-width": sw.toFixed(1) }));
    if (pct > 0) {
      g.append(sv("circle", {
        cx: cx.toFixed(1), cy: cy.toFixed(1), r: r.toFixed(2), fill: "none",
        stroke: rgRingColor(it), "stroke-width": sw.toFixed(1),
        "stroke-linecap": "round",
        "stroke-dasharray": c.toFixed(2),
        "stroke-dashoffset": (c * (1 - pct / 100)).toFixed(2),
        transform: `rotate(-90 ${cx} ${cy})`,
        opacity: it.full ? ".62" : "1",
      }));
    }
    if (it.tick != null && it.tick > 0 && it.tick < 100) {
      const ang = (it.tick / 100) * 2 * Math.PI - Math.PI / 2;
      const x1 = cx + Math.cos(ang) * (r - sw * 0.62), y1 = cy + Math.sin(ang) * (r - sw * 0.62);
      const x2 = cx + Math.cos(ang) * (r + sw * 0.62), y2 = cy + Math.sin(ang) * (r + sw * 0.62);
      g.append(sv("line", { x1: x1.toFixed(1), y1: y1.toFixed(1), x2: x2.toFixed(1), y2: y2.toFixed(1), stroke: "var(--fg-2)", "stroke-width": "1.4", "stroke-linecap": "round", opacity: ".72" }));
    }
  };
  addArc(o, rO, swO);
  if (p.b) addArc(p.b, size * 0.245, 2.5);
  wrap.append(g);
  return wrap;
}
function rgSegsBar(pct, tick, cls) {
  const wrap = el("span", "q-segs-wrap" + (cls ? " " + cls : ""));
  const bars = el("span", "q-segs-bars");
  const exact = Math.min(100, Math.max(0, pct || 0)) / 10;
  for (let i = 0; i < 10; i++) {
    const h = Math.max(0, Math.min(1, exact - i));
    const pip = el("span", "q-seg-pip");
    if (h > 0) {
      const fill = el("i");
      fill.style.height = Math.round(h * 100) + "%";
      pip.append(fill);
    }
    bars.append(pip);
  }
  wrap.append(bars);
  if (tick != null && tick > 0 && tick < 100) {
    const tk = el("span", "q-seg-tick");
    tk.style.left = tick.toFixed(1) + "%";
    wrap.append(tk);
  }
  return wrap;
}
// a window's name split in its pool and its length ("Gemini · 7 days")
function rgSplit(name) {
  const at = name.lastIndexOf(" · ");
  return at < 0 ? { pool: "", win: name } : { pool: name.slice(0, at), win: name.slice(at + 3) };
}
// a window's figure, short: its share when it has one, else what it says
function rgFigure(it) {
  const text = it.q.querySelector(".quota-n")?.textContent.trim() || "";
  const m = text.match(/(\d+(?:\.\d+)?)\s*%/);
  return m ? m[1] + "%" : text;
}
// Build a single v4 gauge widget in the active quotaStyle (water/ring/segs/slim)
function rgGaugeEl(it, opts = {}) {
  const { mini = false, tag = "" } = opts;
  const sev = it.low ? "low" : (it.eta || it.warn) ? "eta" : "";
  const cls = (sev ? " " + sev : "") + (it.full ? " is-full" : "");
  const fig = rgFigure(it);
  if (it.unlimited) {
    const ch = el("span", "v4-unlim-chip");
    ch.append(el("b", "", "∞ " + t("Unlimited")), el("span", "", rgSplit(it.name).win || it.name));
    return ch;
  }
  if (it.v == null) {
    const plain = el("span", "v4-plain-fig" + cls, fig);
    return plain;
  }
  if (quotaStyle === "water") {
    const bar = el("div", "rg-water" + (mini ? " mini" : "") + (it.v === 0 ? " zero" : "") + cls);
    const fill = el("span", "rg-water-fill");
    fill.style.width = Math.min(100, Math.max(0, it.v)) + "%";
    if (it.ca) fill.style.setProperty("--ca", it.ca);
    bar.append(fill);
    if (it.tick != null && it.tick > 0 && it.tick < 100) {
      const tk = el("span", "rg-water-tick");
      tk.style.left = it.tick.toFixed(1) + "%";
      bar.append(tk);
    }
    bar.append(el("span", "rg-fig", fig));
    if (tag) bar.append(el("span", "rg-wtag", tag));
    return bar;
  }
  if (quotaStyle === "ring") {
    const wrap = el("div", "v4-ring-cell" + cls);
    wrap.append(rgSvgRing({ a: it, b: null }, mini ? 22 : 28));
    const txt = el("span", "v4-ring-txt");
    txt.append(el("span", "rg-fig", fig));
    if (tag) txt.append(el("span", "rg-wtag", tag));
    wrap.append(txt);
    return wrap;
  }
  if (quotaStyle === "segs") {
    const wrap = el("div", "v4-segs-cell" + cls);
    wrap.append(rgSegsBar(it.v, it.tick, cls.trim()), el("span", "rg-fig", fig));
    if (tag) wrap.append(el("span", "rg-wtag", tag));
    return wrap;
  }
  const slim = el("div", "v4-slim-cell" + cls);
  const top = el("div", "rg-slim-top");
  top.append(el("span", "rg-fig", fig));
  if (tag) top.append(el("span", "rg-wtag", tag));
  const tr = el("div", "rg-slim-track");
  const fi = el("i");
  fi.style.width = Math.min(100, Math.max(0, it.v)) + "%";
  if (it.ca) fi.style.background = it.ca;
  tr.append(fi);
  if (it.tick != null && it.tick > 0 && it.tick < 100) {
    const tk = el("span", "rg-slim-tick");
    tk.style.left = it.tick.toFixed(1) + "%";
    tr.append(tk);
  }
  slim.append(top, tr);
  return slim;
}
// Outer v4 metadata line beneath a 2-window brief gauge (already filtered by app.js quotaWindows per cardHide)
function rgWinMetaEl(it) {
  const m = it.meta;
  if (!m) return null;
  const parts = [];
  if (m.resetShort) parts.push(el("span", "v4-wm-reset", m.resetShort));
  if (m.etaText) parts.push(el("span", "v4-wm-pace" + (it.low ? " low" : ""), m.etaText));
  else if (m.paceText) {
    parts.push(el("span", "v4-wm-pace" + (it.low ? " low" : it.eta ? " warn" : ""), m.paceText));
  }
  if (m.routedText) parts.push(el("span", "v4-wm-spend", m.routedText));
  if (m.holdsText) parts.push(el("span", "v4-wm-whole", m.holdsText));
  if (!parts.length) return null;
  const line = el("div", "v4-win-meta");
  parts.forEach((p, idx) => {
    if (idx) line.append(el("span", "v4-wm-sep", "·"));
    line.append(p);
  });
  return line;
}
// Build a compact folded account pool summary (used in multi/half/narrow cards)
function rgSmall(p) {
  const ws = p.order?.length ? p.order : [p.b, p.a].filter(Boolean);
  const pool = rgSplit(ws[0]?.name || p.a?.name || "").pool;
  const tip = ws.map((it) => [it.name, it.q.querySelector(".quota-n")?.textContent.trim(), it.meta?.fullReset].filter(Boolean).join(" · ")).join("\n");
  if (quotaStyle === "ring") {
    const r = el("div", "rg rg-sm rg-sm-ring");
    const d = rgSvgRing(p, 30);
    const t2 = el("div", "rg-txt");
    if (pool) t2.append(el("span", "rg-name", pool));
    const nums = el("span", "rg-nums");
    ws.forEach((it, i) => {
      if (i) nums.append(el("span", "rg-sep", " · "));
      const part = el("span", "rg-part" + (it.low ? " low" : it.eta ? " eta" : ""));
      part.append(el("span", "rg-win", rgSplit(it.name).win), " ", el("span", "rg-fig", rgFigure(it)));
      nums.append(part);
    });
    t2.append(nums);
    r.append(d, t2);
    r.title = tip;
    return r;
  }
  const r = el("div", "rg rg-sm rg-sm-" + quotaStyle);
  if (pool) r.append(el("span", "rg-name", pool));
  const lanes = el("div", "rg-lanes");
  for (const it of ws) {
    const cls = (it.low ? "low" : (it.eta || it.warn) ? "eta" : "") + (it.full ? " is-full" : "");
    const win = rgSplit(it.name).win;
    const part = el("div", "rg-part rg-lane" + (cls ? " " + cls : ""));
    if (it.v == null) {
      part.append(el("span", "rg-win", win), el("span", "rg-fig", rgFigure(it)));
    } else if (quotaStyle === "water") {
      part.append(el("span", "rg-win", win), rgGaugeEl(it, { mini: true }));
    } else if (quotaStyle === "segs") {
      part.append(el("span", "rg-win", win), rgSegsBar(it.v, it.tick, cls), el("span", "rg-fig", rgFigure(it)));
    } else {
      const top = el("div", "rg-slim-top");
      top.append(el("span", "rg-win", win), el("span", "rg-fig", rgFigure(it)));
      const tr = el("div", "rg-slim-track");
      const fi = el("i");
      fi.style.width = Math.min(100, Math.max(0, it.v)) + "%";
      if (it.ca) fi.style.background = it.ca;
      tr.append(fi);
      if (it.tick != null && it.tick > 0 && it.tick < 100) {
        const tk = el("span", "rg-slim-tick");
        tk.style.left = it.tick.toFixed(1) + "%";
        tr.append(tk);
      }
      part.append(top, tr);
    }
    lanes.append(part);
  }
  r.append(lanes);
  r.title = tip;
  return r;
}
function rgShortWin(name) {
  if (rgIsShort(name)) return "5h";
  const win = rgSplit(name).win || name;
  if (/^7\s*(days?|天|日|Tage)$/i.test(win.trim())) return "7d";
  return win;
}
// Build a v4 wide-full aligned pool cell (Antigravity Gemini / Claude & GPT pair)
function rgV4PoolCell(poolName, p) {
  const cell = el("div", "v4-pool-col" + (p ? "" : " v4-pool-empty"));
  if (!p) {
    // this account has no such pool (a trial or starter plan without
    // Claude & GPT): say so, an empty cell read as a missing reading
    cell.append(el("span", "v4-pair-lbl-mob", poolName), el("span", "v4-pool-none", "—"));
    cell.title = t("This account has no {pool} quota", { pool: poolName });
    return cell;
  }
  cell.append(el("span", "v4-pair-lbl-mob", poolName));
  const ws = p.order?.length ? p.order : [p.b, p.a].filter(Boolean);
  const tip = ws.map((it) => [it.name, it.q.querySelector(".quota-n")?.textContent.trim(), it.meta?.fullReset].filter(Boolean).join(" · ")).join("\n");
  cell.title = tip;
  if (quotaStyle === "ring") {
    const r = el("div", "rg rg-sm rg-sm-ring v4-pool-ring");
    r.append(rgSvgRing(p, 30));
    const tx = el("div", "rg-txt");
    for (const it of ws) {
      const sub = el("span", "v4-ring-pair-line" + (it.low ? " low" : it.eta ? " eta" : ""));
      sub.append(el("span", "rg-win", rgShortWin(it.name)), " ", el("b", "rg-fig", rgFigure(it)));
      if (it.meta?.inlineReset) sub.append(el("span", "v4-pair-reset", " · " + it.meta.inlineReset));
      tx.append(sub);
    }
    r.append(tx);
    cell.append(r);
    return cell;
  }
  const stack = el("div", "v4-pair-stack");
  for (const it of ws) {
    const line = el("div", "v4-pair-line");
    line.append(el("span", "v4-pair-k", rgShortWin(it.name)), rgGaugeEl(it, { mini: true }));
    if (it.meta?.inlineReset) line.append(el("span", "v4-pair-reset", it.meta.inlineReset));
    stack.append(line);
  }
  cell.append(stack);
  return cell;
}

// Classify card width tier in v4 "wide" mode:
//   wideIsLargePool: large pools >= 3 accounts with windows -> full-bleed table (6 cols)
//   wideHasQuotaChart: 1-2 account card carrying a quota cycle trend chart -> full row with chart beside meters (6 cols, .wide-solo-full)
//   skeleton-card: full row (6 cols, .wide-solo-full) keeping standard card padding
//   3 = half width (2-account groups, single-account subscription/credit/checkin cards without cycle chart)
//   2 = third width (pure balance / wallet / error-only cards)
function wideIsLargePool(c) {
  const hasWin = !!c.querySelector(".quota-windows");
  return hasWin && c.querySelectorAll(".subscription-account").length >= 3;
}
function wideHasQuotaChart(c) {
  return !!c.querySelector(".quota-curve:not(.balance-curve):not(.credit-curve)");
}
function wideTier(c) {
  if (c.classList.contains("skeleton-card") || wideIsLargePool(c) || wideHasQuotaChart(c)) return 6;
  const hasWin = !!c.querySelector(".quota-windows");
  if (!hasWin) return 2;
  return 3;
}

// Compute account status dot class from its windows/errors
function acctStatusOf(items, errEl) {
  if (errEl) return "bad";
  if (!items.length) return "ok";
  if (items.some((it) => it.meta?.expired)) return "expired";
  if (items.some((it) => it.low)) return "bad";
  if (items.some((it) => it.eta || it.warn)) return "warn";
  if (items.some((it) => it.used != null && it.used > 0)) return "active";
  return "ok";
}

// Enhance opened & folded accounts, v4 horizontal tables on wide-full pools,
// unlimited chips, filters, and full-row click folding. Scoped strictly to
// #subscriptionUsage so the tray panel (.pq-card) is completely untouched.
function decorateQuotaUI() {
  const root = $("#subscriptionUsage");
  if (!root) return false;
  const isWide = root.classList.contains("wide");
  let changed = false;

  // 0) Assign v4 width tier classes ahead of decoration so wide-full structure
  //    is built once in-place before packUsage measures card heights.
  for (const b of root.querySelectorAll(".quota-acct-fold")) {
    if (b.title && !b.getAttribute("aria-label")) b.setAttribute("aria-label", b.title);
  }
  for (const card of root.querySelectorAll(":scope > .subscription-card")) {
    const isPool = isWide && wideIsLargePool(card);
    const tier = isWide ? wideTier(card) : 0;
    card.classList.toggle("wide-full", isPool);
    card.classList.toggle("wide-solo-full", isWide && !isPool && tier === 6);
    card.classList.toggle("wide-half", tier === 3);
    card.classList.toggle("wide-third", tier === 2);
  }

  // 1) Multi-account cards:
  //    - Always add count badge and wire clickable account headers (keeping direct
  //      children untouched in multi mode so upstream DOM contracts like quota-look
  //      stay 100% intact).
  //    - Only wrap into .v4-acct-row and build aligned tables on wide-full large pools.
  for (const card of root.querySelectorAll(":scope > .subscription-card.several")) {
    const isWideFull = isWide && card.classList.contains("wide-full");
    const head = card.querySelector(":scope > .subscription-head");
    const directAccts = [...card.querySelectorAll(":scope > .subscription-account")];

    if (card.dataset.v4Built !== (isWide ? "w:" : "m:") + quotaStyle) {
      // Add subtle account count badge to multi-account card heads
      if (head && directAccts.length >= 2 && !head.querySelector(".v4-card-tag")) {
        const prov = card.dataset.provider || card.dataset.key;
        const totalForProv = (quotas || []).filter((q) => q.provider === prov && q.user).length || directAccts.length;
        const titleEl = head.querySelector(":scope > b");
        if (titleEl && totalForProv >= 2) {
          titleEl.after(el("span", "v4-card-tag", t("{n} accounts", { n: totalForProv })));
        }
      }

      // Wire full-row click to expand/collapse in all modes without altering DOM hierarchy
      for (const acct of directAccts) {
        const fold = acct.querySelector(".quota-acct-fold");
        if (fold && !acct.dataset.rowWired) {
          acct.dataset.rowWired = "1";
          acct.classList.add("acct-clickable");
          acct.addEventListener("click", (e) => {
            if (e.target.closest("button, input, a, label, .acct-auto, .acct-eye")) return;
            fold.click();
          });
        }
      }

      if (isWideFull) {
        // Group each account header + its associated meters/body/checkin/balance into .v4-acct-row
        const rowInfos = [];
        for (const acct of directAccts) {
          const brief = acct.classList.contains("brief");
          const row = el("div", "v4-acct-row" + (brief ? " brief" : " open"));
          if (acct.dataset.card) row.dataset.card = acct.dataset.card;
          const extras = [];
          let cur = acct.nextElementSibling;
          while (cur && !cur.classList.contains("subscription-account") && !cur.classList.contains("quota-keys-more") && !cur.classList.contains("quota-accts-more")) {
            const next = cur.nextElementSibling;
            extras.push(cur);
            cur = next;
          }
          acct.before(row);
          row.append(acct, ...extras);

          const qw = brief ? extras.find((e) => e.classList.contains("quota-windows")) : row.querySelector(".q-body .quota-windows");
          const errEl = row.querySelector(".subscription-error");
          const rawItems = qw ? [...qw.children].filter((q) => q.classList.contains("quota")).map(rgItem) : [];
          const pools = rgPools(rawItems).filter((p) => p.a);
          const status = acctStatusOf(rawItems, errEl);
          const isStandby = !errEl && rawItems.length > 0 && rawItems.every((it) => it.unlimited || it.used === 0);
          row.dataset.status = status;
          row.dataset.standby = isStandby ? "1" : "0";

          if (!acct.querySelector(".v4-dot")) {
            acct.prepend(el("span", "v4-dot " + status));
          }
          rowInfos.push({ row, acct, brief, qw, extras, items: rawItems, pools, status, isStandby });
        }

        // Use aligned 2-pool table only when there are exactly 2 pools (3+ pools stay
        // in compact multi-pool flow so no pool is ever silently truncated).
        const poolOrder = [];
        for (const info of rowInfos) {
          for (const p of info.pools) {
            const pn = rgSplit(p.order?.[0]?.name || p.a?.name || "").pool;
            if (pn && !poolOrder.includes(pn)) poolOrder.push(pn);
          }
        }
        const isPoolTable = poolOrder.length === 2 && rowInfos.length >= 2;
        const isTwoWinTable = !isPoolTable && poolOrder.length < 2 && rowInfos.length >= 2 && rowInfos.some((r) => r.pools.length === 1 && r.pools[0].order?.length === 2);
        const sample2 = isTwoWinTable ? (rowInfos.find((r) => r.pools.length === 1 && r.pools[0].order?.length === 2)?.pools[0].order || []) : [];
        const twoWinCols = sample2.length === 2 ? sample2.map((w) => w.name) : [t("5 hours"), t("7 days")];

        // Build brief row contents first so .v4-tbl-head only renders directly above
        // the first folded table row (never floating awkwardly over an expanded row).
        for (const info of rowInfos) {
          if (!info.brief || !info.qw) continue;
          if (isPoolTable && info.pools.length) {
            const byPool = new Map();
            for (const p of info.pools) {
              const pn = rgSplit(p.order?.[0]?.name || p.a?.name || "").pool;
              if (pn) byPool.set(pn, p);
            }
            const colsWrap = el("div", "v4-pool-cols");
            for (const pn of poolOrder) colsWrap.append(rgV4PoolCell(pn, byPool.get(pn) || null));
            info.qw.replaceChildren(colsWrap);
            info.qw.classList.add("rg-brief", "v4-brief-pools");
            info.qw.dataset.rgStyle = quotaStyle;
            info.row.classList.add("v4-row-grid", "tbl-pools");
            changed = true;
          } else if (isTwoWinTable && info.items.length) {
            const slots = [null, null], extraItems = [];
            for (const it of info.items) {
              let idx = twoWinCols.findIndex((c, ci) => !slots[ci] && c === it.name);
              if (idx < 0 && twoWinCols.length === 2 && rgIsShort(twoWinCols[0]) !== rgIsShort(twoWinCols[1])) {
                idx = twoWinCols.findIndex((c, ci) => !slots[ci] && rgIsShort(c) === rgIsShort(it.name));
              }
              if (idx >= 0) slots[idx] = it;
              else extraItems.push(it);
            }
            if (!slots[0] && !slots[1] && info.pools.length === 1 && info.pools[0].order?.length === 2) {
              slots[0] = info.pools[0].order[0];
              slots[1] = info.pools[0].order[1];
              extraItems.length = 0;
            }
            const buildCell = (it) => {
              if (!it) {
                const empty = el("div", "v4-win-cell v4-win-empty");
                empty.setAttribute("aria-hidden", "true");
                return empty;
              }
              const cell = el("div", "v4-win-cell");
              cell.append(rgGaugeEl(it, { tag: rgShortWin(it.name) }));
              const metaEl = rgWinMetaEl(it);
              if (metaEl) cell.append(metaEl);
              cell.title = [it.name, it.q.querySelector(".quota-n")?.textContent.trim(), it.meta?.fullReset].filter(Boolean).join(" · ");
              return cell;
            };
            const cells = el("div", "v4-2win-cols");
            cells.append(buildCell(slots[0]), buildCell(slots[1]));
            for (const ex of extraItems) {
              const cell = buildCell(ex);
              cell.classList.add("v4-win-extra");
              cell.prepend(el("span", "v4-win-exlbl", ex.name));
              cells.append(cell);
            }
            info.qw.replaceChildren(cells);
            info.qw.classList.add("rg-brief", "v4-brief-2win");
            info.qw.dataset.rgStyle = quotaStyle;
            info.row.classList.add("v4-row-grid", "tbl-2win");
            changed = true;
          }
          if (info.row.classList.contains("v4-row-grid") && !info.acct.querySelector(":scope > .v4-acct-head")) {
            const head = el("div", "v4-acct-head");
            for (const ch of [...info.acct.children]) {
              if (!ch.classList.contains("quota-every") && !ch.classList.contains("acct-auto") && !ch.classList.contains("quota-acct-fold")) {
                head.append(ch);
              }
            }
            info.acct.prepend(head);
          }
        }

        let tblHead = null;
        const firstBrief = rowInfos.find((r) => r.row.classList.contains("v4-row-grid"));
        if ((isPoolTable || isTwoWinTable) && firstBrief) {
          card.classList.add(isPoolTable ? "v4-tbl-pools" : "v4-tbl-2win");
          if (isPoolTable) card.dataset.v4Pools = JSON.stringify(poolOrder);
          tblHead = el("div", "v4-tbl-head " + (isPoolTable ? "tbl-pools" : "tbl-2win"));
          if (isPoolTable) {
            tblHead.append(el("span", "", t("Account & plan")));
            for (const pn of poolOrder) tblHead.append(el("span", "", pn));
          } else {
            tblHead.append(
              el("span", "", t("Account · Suffix")),
              el("span", "", twoWinCols[0]),
              el("span", "", twoWinCols[1])
            );
          }
          firstBrief.row.before(tblHead);
        }

        // Add v4 status filter pills (All / Active / Standby) on wide-full large pools
        if (head && rowInfos.length >= 4 && !head.querySelector(".v4-filters")) {
          const prov = card.dataset.provider || card.dataset.key || "";
          const provSubs = (quotas || []).filter((q) => q.provider === prov && q.user);
          const totalStandby = provSubs.filter((q) => !q.error && q.windows?.length && q.windows.every((w) => w.unlimited || (w.used != null && to100(w.used) === 0))).length;
          const totalActive = provSubs.length - totalStandby;
          const activeCnt = provSubs.length ? totalActive : rowInfos.filter((r) => !r.isStandby).length;
          const standbyCnt = provSubs.length ? totalStandby : rowInfos.filter((r) => r.isStandby).length;
          const totalCnt = provSubs.length || rowInfos.length;
          if (activeCnt > 0 && standbyCnt > 0) {
            const curF = quotaFilters.get(prov) || "all";
            const fbox = el("div", "v4-filters");
            const applyFilter = (mode, animate) => {
              quotaFilters.set(prov, mode);
              // When filtering a folded pool to Active or Standby, expand all accounts so
              // the visible count matches the pill badge instead of hiding matches behind "more".
              if (mode !== "all" && rowInfos.length < totalCnt && !usageAcctsAll.has(prov)) {
                usageAcctsAll.add(prov);
                keep("usageAcctsAll", [...usageAcctsAll]);
                markQuotaAnim("filter");
                renderQuotas();
                return;
              }
              for (const b of fbox.querySelectorAll("button")) {
                const on = b.dataset.f === mode;
                b.classList.toggle("on", on);
                b.setAttribute("aria-pressed", String(on));
              }
              for (const r of rowInfos) {
                const hide = (mode === "active" && r.isStandby) || (mode === "standby" && !r.isStandby);
                r.row.hidden = hide;
              }
              if (tblHead) {
                const firstVisBrief = rowInfos.find((r) => !r.row.hidden && r.row.classList.contains("v4-row-grid"));
                tblHead.hidden = !firstVisBrief;
                if (firstVisBrief) firstVisBrief.row.before(tblHead);
              }
              if (animate) {
                const before = new Map();
                if (!calm()) {
                  for (const c of root.querySelectorAll(":scope > .subscription-card[data-key]")) {
                    before.set(c.dataset.key, c.getBoundingClientRect());
                  }
                }
                widePackedSig = "";
                packUsage();
                animateQuotaTransition(root, "filter", before, new Set(), new Map());
              }
            };
            for (const [fk, lbl] of [
              ["all", t("All {n}", { n: totalCnt })],
              ["active", t("Active {n}", { n: activeCnt })],
              ["standby", t("Standby {n}", { n: standbyCnt })],
            ]) {
              const fb = el("button", "v4-fbtn" + (curF === fk ? " on" : ""), lbl);
              fb.type = "button";
              fb.dataset.f = fk;
              fb.setAttribute("aria-pressed", String(curF === fk));
              fb.onclick = (e) => { e.stopPropagation(); applyFilter(fk, true); };
              fbox.append(fb);
            }
            const tag = head.querySelector(".v4-card-tag") || head.querySelector(":scope > b");
            tag?.after(fbox);
            if (curF !== "all") applyFilter(curF, false);
          } else {
            quotaFilters.delete(prov);
          }
        }
      }
      card.dataset.v4Built = (isWide ? "w:" : "m:") + quotaStyle;
    } else if (isWideFull && card.classList.contains("v4-tbl-pools") && card.dataset.v4Pools) {
      // Re-decorate any brief row whose .quota-windows was replaced in-place by familyQuota ("By group" / "Every model")
      const poolOrder = JSON.parse(card.dataset.v4Pools);
      for (const qw of card.querySelectorAll(".v4-acct-row.v4-row-grid > .quota-windows.brief:not(.rg-brief)")) {
        const items = [...qw.children].filter((q) => q.classList.contains("quota")).map(rgItem);
        const pools = rgPools(items).filter((p) => p.a);
        const pNames = pools.map((p) => rgSplit(p.order?.[0]?.name || p.a?.name || "").pool);
        if (pools.length && pNames.every((pn) => poolOrder.includes(pn))) {
          const byPool = new Map();
          pools.forEach((p, idx) => byPool.set(pNames[idx], p));
          const colsWrap = el("div", "v4-pool-cols");
          for (const pn of poolOrder) colsWrap.append(rgV4PoolCell(pn, byPool.get(pn) || null));
          qw.replaceChildren(colsWrap);
          qw.classList.add("rg-brief", "v4-brief-pools");
          qw.dataset.rgStyle = quotaStyle;
          changed = true;
        }
      }
    }
  }

  // 2) Remaining folded accounts' brief rows (multi mode / 2-account cards / fallback)
  for (const qw of root.querySelectorAll(".quota-windows.brief")) {
    if (qw.dataset.rgStyle === quotaStyle && qw.classList.contains("rg-brief")) continue;
    const items = [...qw.children].filter((q) => q.classList.contains("quota")).map(rgItem);
    if (!items.length) continue;
    const pools = rgPools(items).filter((p) => p.a);
    if (!pools.length) continue;
    const row = el("div", "rg-row rg-brief rg-style-" + quotaStyle);
    for (const p of pools) row.append(rgSmall(p));
    qw.replaceChildren(row);
    qw.classList.add("rg-brief");
    qw.dataset.rgStyle = quotaStyle;
    changed = true;
  }

  // 3) Opened accounts' meters & single-account cards (progressive enhancement
  //    keeping .quota-labels/.quota-reset/.quota-eta intact for all tests)
  for (const qw of root.querySelectorAll(".quota-windows:not(.brief)")) {
    const qs = [...qw.querySelectorAll(".quota")];
    const metered = qs.filter((q) => q.dataset.unlimited !== "1");
    const unlims = qs.filter((q) => q.dataset.unlimited === "1");
    qw.classList.toggle("v4-win-1", metered.length === 1);
    qw.classList.toggle("v4-win-2", metered.length === 2);
    qw.classList.toggle("v4-win-3", metered.length === 3);
    if (unlims.length && !qw.dataset.unlimStyled) {
      qw.dataset.unlimStyled = "1";
      const urow = el("div", "v4-unlim-row");
      unlims[0].before(urow);
      for (const uq of unlims) {
        uq.classList.add("v4-unlim");
        urow.append(uq);
      }
    }
    for (const q of qs) {
      if (q.dataset.qStyle === quotaStyle) continue;
      const track = q.querySelector(":scope > .quota-track");
      if (!track || track.style.visibility === "hidden" || q.dataset.unlimited === "1") {
        q.dataset.qStyle = quotaStyle;
        continue;
      }
      const it = rgItem(q);
      const nText = q.querySelector(".quota-n")?.textContent.trim() || "";
      const isSimplePct = !nText.includes("/") && /\d+(?:\.\d+)?\s*%/.test(nText);
      q.classList.toggle("is-full", it.full);
      q.classList.toggle("is-zero", it.v === 0);
      q.dataset.qSimple = isSimplePct ? "1" : "0";
      q.querySelectorAll(":scope > .q-ring-row, :scope > .q-segs-row").forEach((n) => n.remove());
      track.querySelectorAll(":scope > .qw-num").forEach((n) => n.remove());
      if (quotaStyle === "water") {
        const num = el("span", "qw-num", rgFigure(it));
        track.append(num);
      } else if (quotaStyle === "ring") {
        const row = el("div", "q-ring-row");
        const ring = rgSvgRing({ a: it, b: null }, 28);
        const fig = el("span", "q-ring-fig" + (it.low ? " low" : it.eta ? " eta" : ""), rgFigure(it));
        row.append(ring, fig);
        track.after(row);
      } else if (quotaStyle === "segs") {
        const row = el("div", "q-segs-row");
        const cls = (it.low ? "low" : it.eta ? "eta" : "") + (it.full ? " is-full" : "");
        const fig = el("span", "q-segs-fig" + (it.low ? " low" : it.eta ? " eta" : ""), rgFigure(it));
        row.append(rgSegsBar(it.v, it.tick, cls), fig);
        track.after(row);
      }
      q.dataset.qStyle = quotaStyle;
      changed = true;
    }
  }

  // 4) Group expanded account controls (.quota-resets / .quota-autoreset / .quota-credits)
  //    into a crisp v4 inset policy panel inside .q-main while keeping every switch and
  //    action button directly visible & clickable.
  for (const main of root.querySelectorAll(".q-main")) {
    if (main.querySelector(":scope > .v4-policy-box")) continue;
    const parts = [...main.children].filter((node) =>
      node.classList.contains("quota-resets") ||
      node.classList.contains("quota-autoreset") ||
      node.classList.contains("quota-credits"));
    if (!parts.length) continue;
    const pbox = el("div", "v4-policy-box");
    parts[0].before(pbox);
    pbox.append(...parts);
    changed = true;
  }

  return changed;
}

// Compute balanced column spans for v4 wide mode:
// - Promote a solo non-full card sandwiched between two full-width pools to full
//   width so it never leaves an awkward empty half-row beside it.
function computeWideSpans(tiers, cols) {
  const raw = tiers.map((t) => (cols === 6 ? t : cols === 2 ? (t === 6 ? 2 : 1) : 1));
  if (cols <= 1) return raw;
  const out = [...raw];
  let i = 0;
  while (i < out.length) {
    if (out[i] >= cols) { i++; continue; }
    let j = i;
    while (j < out.length && out[j] < cols) j++;
    // Solo non-full card bounded by full-width cards (or alone in a run of 1): fill row
    if (j - i === 1 && j < out.length) out[i] = cols;
    i = j;
  }
  return out;
}

// Compute 6-column / 2-column packed placement for v4 wide mode. Shared by
// packUsage() and window.usageDragLayout() so drag previews match real landing!
function packWideSpans(spans, hs, cols, gap) {
  const ends = Array(cols).fill(0);
  const placed = [];
  for (let i = 0; i < spans.length; i++) {
    let sp = Math.min(cols, spans[i]);
    const h = Math.max(1, hs[i]);
    const rowFlat = Math.max(...ends) - Math.min(...ends) <= 1;
    // Never leave a single non-full card stranded alone on a fresh row before a
    // full-width card or at the end of the grid: expand it to fill the row cleanly.
    if (sp < cols && rowFlat && (i === spans.length - 1 || spans[i + 1] >= cols)) {
      sp = cols;
    }
    if (sp >= cols) {
      const top = Math.max(...ends);
      placed.push({ i, col: 0, span: cols, top, h });
      ends.fill(top + h + gap);
    } else {
      // In 6-column mode, prevent an unusable 1-col orphan gap when a 2-col balance
      // card pairs with a 3-col half card (either after or right before it).
      if (cols === 6 && sp === 2) {
        const leftMax = Math.max(ends[0], ends[1], ends[2]);
        const rightMax = Math.max(ends[3], ends[4], ends[5]);
        const leftFlat = ends[0] === ends[1] && ends[1] === ends[2];
        const rightFlat = ends[3] === ends[4] && ends[4] === ends[5];
        const pairedWithSoloHalf = rowFlat && spans[i + 1] === 3 && (i + 2 >= spans.length || spans[i + 2] >= cols);
        if (pairedWithSoloHalf
          || (leftFlat && rightFlat && Math.abs(leftMax - rightMax) > 1)
          || (ends[2] !== ends[3] && (leftFlat || rightFlat))) {
          sp = 3;
        }
      }
      let bestCol = 0, bestTop = Infinity;
      for (let c = 0; c <= cols - sp; c += sp) {
        const t = Math.max(...ends.slice(c, c + sp));
        if (t < bestTop - 1) { bestTop = t; bestCol = c; }
      }
      placed.push({ i, col: bestCol, span: sp, top: bestTop, h });
      for (let c = bestCol; c < bestCol + sp; c++) ends[c] = bestTop + h + gap;
      // When cards starting on the same top line fill the full width with close heights
      // (e.g., 3 side-by-side balance cards where one shows a "Runs out in N days" line),
      // equalize their row height so their bottoms and charts align cleanly.
      const rowItems = placed.filter((p) => p.span < cols && Math.abs(p.top - bestTop) <= 1);
      if (rowItems.length > 1 && rowItems.reduce((s, p) => s + p.span, 0) === cols) {
        const minH = Math.min(...rowItems.map((p) => p.h));
        const maxH = Math.max(...rowItems.map((p) => p.h));
        if (maxH > minH && maxH - minH <= 72) {
          for (const p of rowItems) p.h = maxH;
          ends.fill(bestTop + maxH + gap);
        }
      }
    }
  }
  return placed;
}

window.usageDragLayout = function (list, cards) {
  if (!list?.classList.contains("packed")) return null;
  // Multi-column masonry mode: preview exact greedy shortest-column slots so
  // swapped cards slide straight to their real masonry positions without jumping.
  if (!list.classList.contains("wide")) {
    const n = usagePacked?.n || 0;
    if (n <= 1) return null;
    return (rects) => {
      const box = list.getBoundingClientRect();
      const colW = (list.clientWidth - (n - 1) * USAGE_GAP) / n;
      const originL = box.left + list.clientLeft;
      const originT = box.top + list.clientTop;
      const stepX = colW + USAGE_GAP;
      const hs = rects.map((r) => Math.ceil(r.height));
      return (order) => {
        const ends = Array(n).fill(0), at = new Array(order.length);
        for (const origIdx of order) {
          const low = Math.min(...ends), c = ends.findIndex((e) => e <= low + 1);
          at[origIdx] = { left: originL + c * stepX, top: originT + ends[c] };
          ends[c] += hs[origIdx] + USAGE_GAP;
        }
        return at;
      };
    };
  }
  const cols = parseInt(list.dataset.wideCols || "0", 10);
  if (cols <= 1) return null;
  const tiers = cards.map(wideTier);
  return (rects) => {
    const box = list.getBoundingClientRect();
    const colW = (list.clientWidth - (cols - 1) * USAGE_GAP) / cols;
    const originL = box.left + list.clientLeft;
    const originT = box.top + list.clientTop;
    const stepX = colW + USAGE_GAP;
    const heights = rects.map((r) => Math.ceil(r.height));
    return (order) => {
      const ordTiers = order.map((idx) => tiers[idx]);
      const ordSpans = computeWideSpans(ordTiers, cols);
      const ordHs = order.map((idx) => heights[idx]);
      const placed = packWideSpans(ordSpans, ordHs, cols, USAGE_GAP);
      const at = new Array(order.length);
      for (const p of placed) {
        const origIdx = order[p.i];
        at[origIdx] = { left: originL + p.col * stepX, top: originT + p.top };
      }
      return at;
    };
  };
};

// Enhance packUsage: decorate meters BEFORE measuring heights so there is no
// double-layout flash or scroll jump; in "wide" mode pack 3 v4 tiers onto a
// 6-column masonry grid (full 6/6, half 3/6, third 2/6), memoized cleanly.
const packUsageBase = packUsage;
let widePackedSig = "", multiPackedSig = "";
const cardContentBottom = (c) => {
  let last = c.lastElementChild;
  while (last && (last.hidden || last.offsetParent === null)) last = last.previousElementSibling;
  return last ? Math.ceil(last.getBoundingClientRect().bottom - c.getBoundingClientRect().top) : 0;
};
function clearWidePack(list, cards) {
  list.classList.remove("packed");
  list.style.gridTemplateColumns = "";
  delete list.dataset.wideCols;
  for (const c of cards) {
    c.style.gridArea = "";
    c.style.gridColumn = "";
    c.style.minHeight = "";
    c.classList.remove("wide-solo-full");
  }
}
// Re-decorate immediately when familyQuota ("Every model" / "By group") replaces
// .quota-windows in place without going through renderQuotas().
$("#subscriptionUsage")?.addEventListener("click", (e) => {
  if (!e.target.closest?.(".quota-every")) return;
  queueMicrotask(() => {
    decorateQuotaUI();
    widePackedSig = "";
    multiPackedSig = "";
    packUsage();
  });
});
packUsage = function () {
  const list = $("#subscriptionUsage");
  if (usagePackFrame) { cancelAnimationFrame(usagePackFrame); usagePackFrame = 0; }
  if (!list || list.classList.contains("sorting")) return;
  decorateQuotaUI();
  list.dataset.qDecorated = quotaStyle;
  const width = list.clientWidth;
  list.classList.toggle("v4-narrow", width > 0 && width < 700);
  if (!list.classList.contains("wide")) {
    const wasWide = !!widePackedSig || !!list.dataset.wideCols;
    widePackedSig = "";
    const cards = [...list.children].filter((c) => !c.classList.contains("drag-slot"));
    for (const c of cards) c.classList.remove("wide-full", "wide-half", "wide-third", "wide-solo-full");
    if (wasWide) clearWidePack(list, cards);
    const mSig = `${width}|${cards.map((c) => c.dataset.key || "").join()}`;
    if (width && cards.length && list.classList.contains("packed") && multiPackedSig === mSig) {
      const unchanged = cards.every((c) => {
        const ph = parseInt(c.dataset.packH || "0", 10);
        const pb = parseInt(c.dataset.packB || "0", 10);
        return ph > 0 && Math.abs(Math.ceil(c.getBoundingClientRect().height) - ph) <= 1 && Math.abs(cardContentBottom(c) - pb) <= 1;
      });
      if (unchanged) return;
    }
    packUsageBase();
    if (width && cards.length && list.classList.contains("packed")) {
      multiPackedSig = mSig;
      for (const c of cards) {
        c.dataset.packH = String(Math.ceil(c.getBoundingClientRect().height));
        c.dataset.packB = String(cardContentBottom(c));
      }
    } else {
      multiPackedSig = "";
    }
    return;
  }
  multiPackedSig = "";
  const cards = [...list.children].filter((c) => !c.classList.contains("drag-slot"));
  if (!width || !cards.length) { widePackedSig = ""; clearWidePack(list, cards); return packUsageBase(); }
  const tiers = cards.map(wideTier);
  const effW = Math.min(width, document.documentElement.clientWidth || width);
  const cols = effW >= 860 ? 6 : effW >= 560 ? 2 : 1;
  const spans = computeWideSpans(tiers, cols);
  const hasSplit = spans.some((s) => s < cols);
  if (cols <= 1 || !hasSplit) {
    widePackedSig = "";
    clearWidePack(list, cards);
    list.style.gridTemplateColumns = "minmax(0, 1fr)";
    fitQuotaAll(list.querySelectorAll(".quota-windows"));
    return;
  }

  const keys = cards.map((c, i) => (c.dataset.key || "") + ":" + spans[i]).join();
  const baseSig = `${width}|${cols}|${keys}`;
  if (list.classList.contains("packed") && widePackedSig === baseSig) {
    const unchanged = cards.every((c) => {
      const prev = parseInt(c.dataset.wideH || "0", 10);
      const pb = parseInt(c.dataset.wideB || "0", 10);
      return prev > 0 && Math.abs(Math.ceil(c.getBoundingClientRect().height) - prev) <= 1 && Math.abs(cardContentBottom(c) - pb) <= 1;
    });
    if (unchanged) return;
  }

  list.classList.remove("packed");
  list.style.gridTemplateColumns = `repeat(${cols}, minmax(0, 1fr))`;
  const measureFor = (spArr) => {
    for (let i = 0; i < cards.length; i++) {
      cards[i].style.gridArea = "";
      cards[i].style.minHeight = "";
      cards[i].classList.toggle("wide-solo-full", !wideIsLargePool(cards[i]) && spArr[i] >= cols);
      cards[i].style.gridColumn = spArr[i] >= cols ? "1 / -1" : `span ${spArr[i]}`;
    }
    fitQuotaAll(list.querySelectorAll(".quota-windows"));
    const out = cards.map((c) => Math.ceil(c.getBoundingClientRect().height));
    for (const c of cards) c.style.gridColumn = "";
    return out;
  };
  let hs = measureFor(spans);
  let placed = packWideSpans(spans, hs, cols, USAGE_GAP);
  // If any orphan card expanded from half/third to full or third to half, re-measure
  // heights at the final column width so curves & wrapping align with zero dead gap.
  if (placed.some((p) => p.span !== spans[p.i])) {
    const finalSpans = spans.slice();
    for (const p of placed) finalSpans[p.i] = p.span;
    hs = measureFor(finalSpans);
    placed = packWideSpans(finalSpans, hs, cols, USAGE_GAP);
  }
  // Align bottoms of cards ending a horizontal band (before a full-width card or
  // at the end of the grid) when close in height, matching upstream packUsage's polish.
  const displayH = new Map();
  let band = [];
  const flushBand = () => {
    if (band.length >= 2) {
      const bandEnd = Math.max(...band.map((p) => p.top + p.h));
      const lastInCol = Array(cols).fill(null);
      for (const p of band) for (let c = p.col; c < p.col + p.span; c++) lastInCol[c] = p;
      for (const p of band) {
        let bottomMost = true;
        for (let c = p.col; c < p.col + p.span; c++) if (lastInCol[c] !== p) { bottomMost = false; break; }
        const targetH = bandEnd - p.top;
        if (bottomMost && targetH > p.h && targetH - p.h <= 140) displayH.set(p.i, targetH);
      }
    }
    band = [];
  };
  for (const p of placed) {
    if (p.span >= cols) flushBand();
    else band.push(p);
  }
  flushBand();

  widePackedSig = baseSig;
  list.dataset.wideCols = String(cols);
  list.classList.add("packed");
  for (const p of placed) {
    const dh = displayH.get(p.i) || p.h;
    const area = `${p.top + 1} / ${p.col + 1} / span ${dh} / span ${p.span}`;
    if (cards[p.i].style.gridArea !== area) cards[p.i].style.gridArea = area;
    const min = dh > hs[p.i] ? `${dh}px` : "";
    if (cards[p.i].style.minHeight !== min) cards[p.i].style.minHeight = min;
  }
  for (const p of placed) {
    const dh = displayH.get(p.i) || p.h;
    cards[p.i].dataset.wideH = String(dh);
    cards[p.i].dataset.wideB = String(cardContentBottom(cards[p.i]));
  }
};

// Wrap user-triggered quota mutations so FLIP / drawer / chevron / meter animations run
// smoothly on user actions while background polling stays completely quiet.
const setQuotaLeftOrig = setQuotaLeft;
setQuotaLeft = function (on) {
  markQuotaAnim("mode");
  const pick = $("#quotaMode");
  if (pick && !pick.hidden) {
    const opts = [...pick.querySelectorAll(".opt")];
    opts.forEach((b, i) => b.classList.toggle("on", (i === 1) === !!on));
    slide(pick, "quotaMode");
  }
  return setQuotaLeftOrig(on);
};
const setUsageAcctsOrig = setUsageAccts;
setUsageAccts = function (list, open, byMore) {
  markQuotaAnim("fold");
  return setUsageAcctsOrig(list, open, byMore);
};
const moveUsageOrig = moveUsage;
moveUsage = async function (key, to) {
  const list = mode === "panel" ? null : $("#subscriptionUsage");
  if (!list || !list.children.length) return moveUsageOrig(key, to);
  const cards = [...list.children].filter((c) => !c.classList.contains("drag-slot"));
  const keys = cards.map((c) => c.dataset.key);
  const from = keys.indexOf(key);
  if (from < 0 || to < 0 || to >= keys.length || to === from) return;
  const byDrag = !!list.querySelector('.us-handle[data-dragged="1"]');
  const before = new Map();
  if (!byDrag && !calm()) {
    for (const c of cards) before.set(c.dataset.key, c.getBoundingClientRect());
  }
  keys.splice(to, 0, ...keys.splice(from, 1));
  const prev = state.settings;
  const order = [...keys, ...(prev.usageOrder || []).filter((k) => !keys.includes(k))];
  state.settings = { ...prev, usageOrder: order };

  // Reorder the live card DOM node in place instead of destroying and rebuilding
  // all cards & SVG curves on drop — instant landing with zero rebuild jank, while
  // keeping smooth FLIP for Alt+Arrow keyboard reorders.
  const moved = cards[from];
  const ref = to > from ? cards[to].nextSibling : cards[to];
  const scroller = $("#view-usage");
  const prevTop = scroller ? scroller.scrollTop : 0;
  list.insertBefore(moved, ref);
  widePackedSig = "";
  multiPackedSig = "";
  packUsageNow(list);
  quotasDrawnSig = quotasSig();
  if (scroller && prevTop > 0 && scroller.scrollTop !== prevTop) scroller.scrollTop = prevTop;
  if (!byDrag) animateQuotaTransition(list, "order", before, new Set(), new Map());
  renderPanelQuota(true);

  try {
    const s = await api("usage/arrange", { order });
    state.settings = { ...state.settings, usageOrder: s.usageOrder || [] };
    quotasDrawnSig = quotasSig();
  } catch (e) {
    state.settings = prev;
    renderQuotas();
    statusErr(e);
  }
};

function animateQuotaTransition(list, reason, beforeRects, beforeOpen, beforeFolds) {
  if (!list || !reason || calm()) return;
  const ease = "cubic-bezier(.22, 1, .36, 1)";
  // 1) FLIP reposition animation for cards that moved
  if (beforeRects.size) {
    for (const card of list.querySelectorAll(":scope > .subscription-card[data-key]")) {
      const prev = beforeRects.get(card.dataset.key);
      if (!prev) continue;
      const now = card.getBoundingClientRect();
      const dx = prev.left - now.left, dy = prev.top - now.top;
      if (Math.abs(dx) > 1 || Math.abs(dy) > 1) {
        card.animate([
          { transform: `translate(${dx.toFixed(1)}px, ${dy.toFixed(1)}px)` },
          { transform: "none" },
        ], { duration: 260, easing: ease });
      }
    }
  }
  // 2) Newly opened account drawers & toggled fold chevrons (works in both wide & multi)
  if (reason === "fold") {
    for (const acct of list.querySelectorAll(".subscription-account:not(.brief)[data-card]")) {
      if (!beforeOpen.has(acct.dataset.card)) {
        const body = acct.nextElementSibling?.classList.contains("q-body") ? acct.nextElementSibling : null;
        body?.animate([
          { opacity: 0, transform: "translateY(-6px)" },
          { opacity: 1, transform: "none" },
        ], { duration: 220, easing: ease });
      }
    }
    for (const acct of list.querySelectorAll(".subscription-account[data-card]")) {
      const prevExp = beforeFolds.get(acct.dataset.card);
      const fold = acct.querySelector(".quota-acct-fold");
      const nowExp = fold?.getAttribute("aria-expanded");
      const ic = fold?.querySelector("svg");
      if (ic && prevExp && nowExp && prevExp !== nowExp) {
        ic.animate([
          { transform: prevExp === "true" ? "rotate(180deg)" : "rotate(0deg)" },
          { transform: nowExp === "true" ? "rotate(180deg)" : "rotate(0deg)" },
        ], { duration: 190, easing: ease });
      }
    }
  }
  // 3) Subtle gauge fill motion when switching Used/Left, style A-D, or aggregate mode
  if (reason === "mode" || reason === "style" || reason === "allmode" || reason === "details") {
    for (const fill of list.querySelectorAll(".quota-track > i, .rg-water-fill, .quota-all-bar > i")) {
      fill.animate([
        { opacity: 0.45, transform: "scaleX(.86)", transformOrigin: "left center" },
        { opacity: 1, transform: "none", transformOrigin: "left center" },
      ], { duration: 220, easing: ease });
    }
  }
}

const renderQuotasDrawn = renderQuotas;
renderQuotas = function (lazy) {
  if (mode === "window" && (view !== "usage" || usageTab !== "usage")) {
    closeQuotaDisplayPop();
    quotasStale = true;
    return;
  }
  // Never clear layout memoization or DOM metadata if a background poll fires mid-drag.
  if (mode !== "panel" && usageArranging) return renderQuotasDrawn(lazy);
  const sig = quotasSig();
  const list = $("#subscriptionUsage");
  if (lazy && sig === quotasDrawnSig && list?.hasChildNodes()) {
    renderPanelQuota(true);
    return;
  }
  const reason = lazy ? "" : quotaAnimReason;
  quotaAnimReason = "";
  const beforeRects = new Map(), beforeOpen = new Set(), beforeFolds = new Map();
  if (reason && list && !calm()) {
    for (const c of list.querySelectorAll(":scope > .subscription-card[data-key]")) {
      beforeRects.set(c.dataset.key, c.getBoundingClientRect());
    }
    if (reason === "fold") {
      for (const a of list.querySelectorAll(".subscription-account:not(.brief)[data-card]")) beforeOpen.add(a.dataset.card);
      for (const a of list.querySelectorAll(".subscription-account[data-card]")) {
        const f = a.querySelector(".quota-acct-fold");
        if (f) beforeFolds.set(a.dataset.card, f.getAttribute("aria-expanded"));
      }
    }
  }
  quotasStale = false;
  quotasDrawnSig = sig;
  widePackedSig = "";
  multiPackedSig = "";
  if (list) delete list.dataset.qDecorated;
  const scroller = $("#view-usage");
  const prevTop = scroller ? scroller.scrollTop : 0;
  // Hold the list's height across replaceChildren() + slide() so the browser
  // never clamps #view-usage.scrollTop or fires a spurious scroll jump.
  const prevH = list ? list.offsetHeight : 0;
  if (list && prevH > 0) list.style.minHeight = prevH + "px";
  try {
    renderQuotasDrawn(lazy);
  } finally {
    if (list && prevH > 0) list.style.minHeight = "";
  }
  if (scroller && prevTop > 0 && scroller.scrollTop !== prevTop) {
    scroller.scrollTop = prevTop;
  }
  animateQuotaTransition(list, reason, beforeRects, beforeOpen, beforeFolds);
};

// ---- the curve's window ------------------------------------------------------
// Every window an account has can be the one the curve draws, the 5-hour one
// too: a row of choices above the chart, the same pick from a line beside a
// ring. The curve itself is the source's (quotaChart).
const quotaPicks = new Map(); // account -> the window's line name
const quotaChartDrawn = quotaChart;
quotaChart = function (sub) {
  if (quotaRange === "off") return quotaChartDrawn(sub);
  const lines = quotaLines(sub);
  if (!lines.length) return quotaChartDrawn(sub);
  const key = usageAcctKey(sub);
  const draw = (name) => {
    const line = name ? lines.find((l) => l.name === name) : null;
    const box = quotaChartDrawn(line ? { ...sub, windows: [line.window] } : sub);
    if (!box) return null;
    const activeName = line ? line.name : (box.dataset.activeLine || lines[0]?.name || "");
    box.dataset.picked = activeName;
    const chips = el("div", "rg-chips");
    chips.setAttribute("role", "group");
    chips.setAttribute("aria-label", t("Pick the window this curve draws"));
    for (const l of lines) {
      const on = activeName === l.name;
      const b = el("button", "rg-chip" + (on ? " on" : ""), l.label);
      b.type = "button";
      b.setAttribute("aria-pressed", on ? "true" : "false");
      b.onclick = () => box.rgPick(l.name);
      chips.append(b);
    }
    // the chart picks by name, from a chip or from a window's line beside its ring
    box.rgPick = (n) => {
      const l = lines.find((x) => x.name === n || x.label === n || x.label.split(" · ").pop() === n);
      if (!l) return;
      quotaPicks.set(key, l.name);
      const next = draw(l.name);
      if (!next) return;
      box.replaceWith(next);
    };
    box.prepend(chips);
    return box;
  };
  return draw(quotaPicks.get(key));
};
