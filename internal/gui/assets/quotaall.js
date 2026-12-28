// A provider's accounts together (CryptoSarom on X: how much of a model is
// left matters more than which account it is on). app.js imports this once
// some provider has two accounts (quotaAllJS), and the Routing page once a
// group's row says what its accounts have left, so it weighs nothing on
// the core.
//
// mergeQuotas: one provider's accounts as one figure a window. Only what
// reads alike is put together: a counted window (WorkBuddy's credits) adds
// its amounts and limits, a wallet its balances, each in one unit; a window
// said only as a share is averaged, and only over accounts on one plan,
// whose windows are the same size, so the mean is the share of their
// allowance together. A share is never added to a count. An account whose
// reading failed is not 0 but unknown: it is left out and counted as that;
// so is a window an earlier reading (asOf) stands in for whose reset has
// passed. A window only the vendor's text says has nothing to add up and is
// left out. Unlimited only where every account read says so, and one
// account's window alone is that account's, already below: only what two
// or more have goes together (a Plus and a Pro account have no 5 hours in
// common). The windows keep their family and pool, so familyWindows folds
// them as an account's. accounts: those with a reading; unknown: those
// without.
//
// quotaAll: the strip of them under a Usage card's or the tray panel's
// head: "All 3 accounts", each window's figure and a thin bar, and how many
// couldn't be read. An account turned off or paused (off) is left out, and
// the head then says "2 accounts in use". Nothing when fewer than two
// accounts read, or nothing of theirs adds up. No account is named in it
// (Hide accounts).
const ONE_BALANCE = /^([^\d-]*)(-?\d[\d,]*(?:\.\d+)?)(\D*)$/;
function mergeQuotas(subs, now = Date.now(), opts = false) {
  const combinePlans = typeof opts === "boolean" ? opts : !!opts?.combinePlans;
  const includeSinglePlan = typeof opts === "object" && !!opts?.includeSinglePlan;
  const read = subs.filter((q) => !q.error && (q.windows?.length || q.balance));
  const unknown = subs.length - read.length;
  const plans = new Set(read.map((q) => q.plan || ""));
  const planTotals = new Map();
  for (const q of read) {
    const p = q.plan || "";
    planTotals.set(p, (planTotals.get(p) || 0) + 1);
  }
  const by = new Map();
  for (const q of read) {
    for (const w of q.windows || []) {
      if (w.text) continue;
      const kind = w.unlimited ? "u" : w.limit > 0 ? "c" : w.balance != null ? "b" : w.used != null ? (combinePlans ? "p:*" : "p:" + (q.plan || "")) : "";
      if (!kind) continue;
      const k = JSON.stringify([w.name, w.family || "", w.pool || "", w.unit || "", kind]);
      let m = by.get(k);
      if (!m) by.set(k, (m = { w, kind, plan: combinePlans ? "" : (q.plan || ""), planCounts: new Map(), n: 0, stale: 0, amount: 0, limit: 0, balance: 0, used: 0, even: 0, evenN: 0, soon: null, routedCalls: 0, routedDirect: 0, routedTokens: 0, routedCost: 0, routedPriced: true }));
      // a kept window that has reset since it was read (notReadSince) is
      // not known to be full: counted out, as stale (plugins#1923)
      if (w.notReadSince || q.asOf && w.resetsAt && Date.parse(w.resetsAt) <= now) { m.stale++; continue; }
      m.n++;
      if (combinePlans && plans.size > 1) {
        const pk = q.plan || t("Other");
        m.planCounts.set(pk, (m.planCounts.get(pk) || 0) + 1);
      }
      if (kind === "c") { m.amount += Math.max(0, w.amount || 0); m.limit += w.limit; }
      else if (kind === "b") m.balance += w.balance;
      else if (kind !== "u") m.used += to100(w.used);
      // how much of it an even pace would have used by now, weighed as its
      // used is, for the strip's colour
      const s = Date.parse(w.startsAt), e = Date.parse(w.resetsAt);
      if (now >= s && now < e) { m.evenN++; m.even += ((now - s) / (e - s)) * (kind === "c" ? w.limit : 100); }
      const r = w.routed?.calls ? w.routed : w.holds?.routed;
      if (r?.calls > 0) {
        m.routedCalls += r.calls;
        m.routedDirect += r.directCalls || 0;
        m.routedTokens += r.tokens || 0;
        m.routedCost += r.cost || 0;
        if (!r.priced && !(r.cost > 0)) m.routedPriced = false;
      }
      const at = w.resetsAt && Date.parse(w.resetsAt);
      if (at > now && (m.soon == null || at < m.soon)) m.soon = at;
    }
  }
  const windows = [];
  // what is left on the accounts besides their windows, added up: their
  // balances ("1,200 credits", "$12.50") of one unit, which no window
  // stands for (CryptoSarom on X: two MiniMax Code accounts' credits read
  // as one account's, the strip adding their windows and none of their
  // balances, the panel showing one account under it). A balance a window
  // of its card tells (withoutRepeat's repeats) counts all the same, so the
  // sum is every account's, not only those whose window says another
  // figure; one of them alone, or one every account's window tells
  // already, is none
  const bals = new Map();
  for (const q of read) {
    const s = q.balance || q.repeats, m = !q.balanceParts?.length && String(s || "").match(ONE_BALANCE);
    if (!m || /^\s*[kmb万亿]/i.test(m[3])) continue;
    const k = m[1] + "|" + m[3];
    if (!bals.has(k)) bals.set(k, { s, n: 0, total: 0, told: 0 });
    const b = bals.get(k);
    b.n++;
    b.total += Number(m[2].replace(/,/g, ""));
    if (!q.balance || globalThis.balanceRepeated?.(q)) b.told++;
  }
  for (const m of by.values()) {
    const keepSingle = includeSinglePlan && !combinePlans && plans.size > 1 && m.kind.startsWith("p:") && m.n === 1 && (planTotals.get(m.plan) || 0) === 1;
    if (m.n < 2 && !keepSingle) continue; // one account's is already below unless showing a 1-account plan in By-plan view
    if (m.kind === "u" && m.n < read.length) continue;
    const { w } = m;
    const out = { name: w.name, family: w.family, pool: w.pool, unit: w.unit, accounts: m.n, unknown: m.stale, how: m.kind[0] };
    if (m.kind === "u") out.unlimited = true;
    else if (m.kind === "c") Object.assign(out, { amount: m.amount, limit: m.limit, used: (100 * m.amount) / m.limit });
    else if (m.kind === "b") out.balance = m.balance;
    else {
      out.used = Math.round((10 * m.used) / m.n) / 10;
      if (!combinePlans && plans.size > 1) {
        out.plan = m.plan;
        out.planTotal = planTotals.get(m.plan) || m.n;
      }
      if (combinePlans && m.planCounts.size > 1) out.plansNote = [...m.planCounts.entries()].map(([p, c]) => `${p} ${c}`).join(" · ");
    }
    if (m.routedCalls > 0) out.routed = { calls: m.routedCalls, directCalls: m.routedDirect, tokens: m.routedTokens, cost: m.routedCost, priced: m.routedPriced && m.routedCost > 0 };
    // known only when every account's is; over it by a whole point, as Pace
    if (out.used != null && m.evenN === m.n) out.overPace = Math.round(out.used - (m.kind === "c" ? (100 * m.even) / m.limit : m.even / m.n)) > 0;
    if (m.soon) out.firstReset = new Date(m.soon).toISOString();
    windows.push(out);
  }
  for (const [k, b] of bals) {
    if (b.n < 2 || b.told === b.n) continue;
    const [pre, unit] = k.split("|"), total = Math.round(b.total * 100) / 100;
    // a word after the amount is its unit ("credits"); a sign before it,
    // money, written as the balances are ("$1,650.50")
    windows.push({ name: "Balance", balance: total, ...(pre.trim() ? { shown: balanceAmount({ balance: b.s }, total) } : { unit: unit.trim() }),
      accounts: b.n, unknown: 0, held: 0, how: "b", sum: true });
  }
  return { accounts: read.length, unknown, windows, multiPlan: plans.size > 1, planTotals: Object.fromEntries(planTotals) };
}
let quotaAllMode = "all";
try {
  if (localStorage.getItem("magpie.quotaAllMode") === "plan") quotaAllMode = "plan";
} catch {}
window.quotaAllMode = quotaAllMode;
// quotaAll: the strip (above)
function quotaAll(cards, cls = "", max = Infinity) {
  // an account turned off or paused (off, provider.WithAccountsOff) is
  // none of what is left: the strip is of the others (蛋仔 on Discord)
  const subs = cards.filter((q) => !q.off), offs = cards.length - subs.length;
  if (subs.length < 2) return null;
  const byPlan = mergeQuotas(subs);
  if (byPlan.accounts < 2 || !byPlan.windows.length) return null;
  const hasMultiPlans = byPlan.multiPlan && byPlan.windows.some((w) => w.how === "p");
  const canSwitch = !cls && hasMultiPlans;
  const modeNow = hasMultiPlans ? (canSwitch ? quotaAllMode : "all") : "plan";
  const all = hasMultiPlans
    ? mergeQuotas(subs, Date.now(), modeNow === "all" ? { combinePlans: true } : { includeSinglePlan: true })
    : byPlan;
  const box = el("div", "quota-all" + (cls ? " " + cls : ""));
  const head = el("span", "quota-all-head");
  const lead = el("span", "", t(offs ? "{n} accounts in use" : "All {n} accounts", { n: subs.length }));
  head.title = lead.title = [
    t("These accounts' windows together: amounts of one unit are added up; a window said only as a share is the mean of the accounts on one plan, which have the same allowance. Each account is below."),
    offs && t("{n} turned off: left out", { n: offs }),
  ].filter(Boolean).join("\n");
  head.append(lead);
  if (canSwitch) {
    const sw = el("span", "segs quota-all-switch");
    const swKey = "quotaAll:" + (subs[0]?.provider || "");
    for (const [k, label] of [["all", "All combined"], ["plan", "By plan"]]) {
      const b = el("button", "opt qas-btn" + (modeNow === k ? " on" : ""), t(label));
      b.type = "button";
      b.setAttribute("aria-pressed", String(modeNow === k));
      b.onclick = (e) => {
        e.stopPropagation();
        if (quotaAllMode === k) return;
        for (const x of sw.querySelectorAll(".opt")) {
          x.classList.toggle("on", x === b);
          x.setAttribute("aria-pressed", String(x === b));
        }
        slide(sw, swKey);
        quotaAllMode = k;
        window.quotaAllMode = k;
        try { localStorage.setItem("magpie.quotaAllMode", k); } catch {}
        window.markQuotaAnim?.("allmode");
        requestAnimationFrame(() => renderQuotas());
      };
      sw.append(b);
    }
    head.append(sw);
    queueSlide(sw, swKey);
  }
  const byPlanGroups = modeNow === "plan" && hasMultiPlans;
  let shown = [], planSections = null;
  if (byPlanGroups) {
    const shareByPlan = new Map(), otherWs = [];
    for (const w of all.windows) {
      if (w.how === "p") {
        const pk = w.plan || "";
        if (!shareByPlan.has(pk)) shareByPlan.set(pk, []);
        shareByPlan.get(pk).push(w);
      } else otherWs.push(w);
    }
    planSections = [...shareByPlan.entries()]
      .sort((a, b) => (all.planTotals?.[b[0]] || 0) - (all.planTotals?.[a[0]] || 0))
      .map(([plan, list]) => ({ plan, total: all.planTotals?.[plan] || 0, ws: familyWindows(list) }));
    const extra = familyWindows(otherWs);
    shown = [...planSections.flatMap((s) => s.ws), ...extra];
    if (extra.length) planSections.push({ plan: null, total: all.accounts, ws: extra });
  } else {
    const ws = familyWindows(all.windows), sums = ws.filter((w) => w.sum);
    shown = [...ws.filter((w) => !w.sum).slice(0, Math.max(0, max - sums.length)), ...sums.slice(0, max)];
  }
  // Always aggregate routed window totals across plans by window name so
  // switching to "By plan" never prints duplicate window names in the header.
  const routedByWin = new Map();
  for (const w of shown) {
    if (w.how !== "p" || !(w.routed?.calls > 0)) continue;
    let acc = routedByWin.get(w.name);
    if (!acc) routedByWin.set(w.name, (acc = { name: w.name, calls: 0, directCalls: 0, tokens: 0, cost: 0, priced: true }));
    acc.calls += w.routed.calls;
    acc.directCalls += w.routed.directCalls || 0;
    acc.tokens += w.routed.tokens || 0;
    acc.cost += w.routed.cost || 0;
    if (!w.routed.priced) acc.priced = false;
  }
  const routedAcc = [...routedByWin.values()];
  const routedParts = routedAcc.map((r) => {
    const val = r.priced && r.cost > 0 ? fmtCost({ cost: r.cost }) : fmtN(r.tokens);
    return `${t(r.name)} ${val}`;
  });
  if (routedParts.length) {
    const hasDirect = routedAcc.some((r) => r.directCalls > 0);
    const rs = el("span", "quota-all-routed", t("Window: {parts}", { parts: routedParts.join(" · ") }) + (hasDirect ? " " + t("(incl. direct)") : ""));
    rs.title = t("Combined usage across these accounts in the current windows (gateway + matched local sessions)");
    head.append(rs);
  }
  box.append(head);
  const appendItem = (w, groupTotal, hidePlan) => {
    const u = w.used != null ? to100(w.used) : 0;
    const sev = !w.unlimited && !quotaNoShare(w) ? (u >= 90 ? " low" : u >= 75 && w.overPace !== false ? " warn" : "") : "";
    const item = el("span", "quota-all-w" + sev);
    const baseName = t(w.name) + (!hidePlan && w.plan ? " · " + w.plan : "");
    const nameEl = el("span", "quota-all-name", baseName);
    if (groupTotal > 1 && w.accounts > 0 && w.accounts < groupTotal) {
      nameEl.append(el("span", "quota-all-cnt", ` (${w.accounts}/${groupTotal})`));
    }
    item.append(nameEl, el("span", "quota-all-n", quotaText(w)));
    if (!w.unlimited && !quotaNoShare(w)) {
      const bar = el("span", "quota-all-bar" + (to100(w.used) >= 90 ? " full" : ""));
      const fill = el("i");
      fill.style.width = quotaFill(w) + "%";
      bar.append(fill);
      item.append(bar);
    }
    item.title = tipLines(
      baseName + " · " + quotaText(w),
      w.plansNote
        ? t("Average across {n} accounts ({plans})", { n: w.accounts, plans: w.plansNote })
        : w.how === "p" && w.accounts === 1
          ? t("1 account on this plan")
          : t(w.how === "p" ? "The mean of {n} accounts on one plan" : w.how === "u" ? "Unlimited on each of {n} accounts" : "Added up over {n} accounts", { n: w.accounts }),
      w.routed?.calls > 0 && t("Routed across these accounts: {tokens} tokens in {calls} calls", { tokens: fmtN(w.routed.tokens), calls: w.routed.calls }) + (w.routed.priced ? " · ≈" + fmtCost({ cost: w.routed.cost }) : ""),
      w.unknown && t("{n} more read before it started again: left out", { n: w.unknown }),
      w.firstReset && t("The first of them starts again {when}", { when: resetClock(new Date(w.firstReset)) }),
      w.tiers && "\n" + tiersText(w));
    box.append(item);
  };
  if (planSections) {
    for (const sec of planSections) {
      if (sec.plan !== null) {
        const lbl = (sec.plan || t("Other")) + (sec.total ? ` (${sec.total})` : "");
        box.append(el("span", "quota-all-plan", lbl));
      }
      for (const w of sec.ws) appendItem(w, sec.total, true);
    }
  } else {
    for (const w of shown) appendItem(w, all.accounts, false);
  }
  if (all.unknown) {
    const u = el("span", "quota-all-unknown", t("{n} couldn't be read", { n: all.unknown }));
    u.title = t("An account whose reading failed isn't counted as empty or full: it is left out of these figures");
    box.append(u);
  }
  return box;
}
window.mergeQuotas = mergeQuotas;
window.quotaAll = quotaAll;
