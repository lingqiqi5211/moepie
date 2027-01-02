// Lazy-loaded Antigravity account health check and single-account probe UI.
// Loaded on demand when the user runs "Check accounts" or "Test request"
// under Antigravity in the Providers editor.

window.agyCheckState = window.agyCheckState || { running: false, byUser: {}, testing: {} };

const AGY_HEALTH_LABELS = {
  ok: "Normal",
  auth_revoked: "Sign-in revoked",
  verify_required: "Verification required",
  suspended: "Suspended",
  account_inactive: "Account inactive",
  ineligible: "Ineligible",
  region_unsupported: "Region unsupported",
  no_models: "No models available",
  quota_exhausted: "Quota at 0%",
  local_error: "Local credential error",
  transient_error: "Check failed",
  inference_error: "Test request failed",
};

function agyHealthTone(st) {
  if (st === "ok") return "ok";
  if (st === "verify_required" || st === "quota_exhausted" || st === "transient_error") return "warn";
  return "bad";
}

window.agyCheckRun = async function agyCheckRun(p, opts = {}) {
  const st = window.agyCheckState;
  if (st.running) return;
  st.running = true;
  renderProviders(true);
  try {
    // asked for by hand, perhaps just after verifying: ask Google again, not
    // only the rest the last refusal left
    const r = await api("login/check", { agent: "antigravity", force: true, ...opts });
    const list = r?.results || [];
    if (!opts.users?.length) st.byUser = {};
    for (const item of list) {
      if (!item?.user) continue;
      st.byUser[String(item.user).toLowerCase()] = item;
    }
    const okCount = list.filter((x) => x.ok).length;
    const badCount = list.length - okCount;
    status(
      list.length
        ? t("Checked {n} accounts: {ok} healthy, {bad} need attention", { n: list.length, ok: okCount, bad: badCount })
        : t("No Antigravity accounts to check"),
      badCount ? "err" : "ok"
    );
  } catch (e) {
    status(e.message, "err");
  } finally {
    st.running = false;
    renderProviders(true);
  }
};

window.agyTestOne = async function agyTestOne(p, user) {
  const st = window.agyCheckState;
  const key = String(user || "").toLowerCase();
  if (!key || st.testing[key]) return;
  st.testing[key] = true;
  renderProviders(true);
  try {
    const r = await api("provider/test", { id: p.id, user });
    const first = r?.results?.[0];
    if (!first) {
      st.byUser[key] = { user, status: "inference_error", ok: false, source: "inference", message: t("No response from test request") };
      status(t("No response from test request"), "err");
    } else if (first.ok) {
      st.byUser[key] = {
        user,
        status: "ok",
        ok: true,
        source: "inference",
        ms: first.ms,
        message: [first.model, first.ms != null ? first.ms + " ms" : ""].filter(Boolean).join(" · "),
      };
      status(t("{user} answered ({ms} ms)", { user, ms: first.ms || 0 }), "ok");
    } else {
      const vurl = verifyLinkOf(first.error);
      st.byUser[key] = {
        user,
        status: vurl ? "verify_required" : "inference_error",
        ok: false,
        source: "inference",
        ms: first.ms,
        message: first.error || t("Test request failed"),
        verifyURL: vurl,
      };
      status(t("{user}: {error}", { user, error: first.error || t("Test request failed") }), "err");
    }
  } catch (e) {
    st.byUser[key] = { user, status: "inference_error", ok: false, source: "inference", message: e.message };
    status(e.message, "err");
  } finally {
    delete st.testing[key];
    renderProviders(true);
  }
};

window.agyCheckRenderRow = function agyCheckRenderRow(row, user, line) {
  const st = window.agyCheckState;
  const key = String(user || "").toLowerCase();
  const testing = !!st?.testing?.[key];
  const r = st?.byUser?.[key];
  if (!testing && !r) return;
  const target = line || row.querySelector(".acc-line");
  const putTag = (tag) => {
    if (!target) return;
    target.classList.add("has-agy-tag");
    const grow = target.querySelector(":scope > .grow");
    if (grow) target.insertBefore(tag, grow);
    else target.append(tag);
  };
  if (testing) {
    const tag = el("span", "agy-check-badge warn agy-check-tag", t("Testing request…"));
    tag.title = t("Testing request…");
    putTag(tag);
    return;
  }
  const tone = agyHealthTone(r.status);
  const label = t(AGY_HEALTH_LABELS[r.status] || r.status);
  const vurl = verifyLinkOf(r.message, r.verifyURL);
  let msg = r.message || "";
  if (vurl) msg = msg.replace(/\s*—\s*this Google account needs to be verified:.*$/i, "").trim();
  const tag = el("span", "agy-check-badge " + tone + " agy-check-tag", label);
  const tip = [label, r.track, msg, r.ms > 0 ? r.ms + " ms" : ""].filter(Boolean).join(" · ");
  if (tip) tag.title = tip;
  putTag(tag);
  if (r.ok || (!vurl && !msg)) return;
  const box = el("div", "agy-check-line");
  const head = el("div", "agy-check-head");
  if (r.track) head.append(el("span", "agy-check-track", r.track));
  if (msg) head.append(el("span", "agy-check-msg", msg));
  const dismiss = el("button", "agy-check-dismiss", "×");
  dismiss.type = "button";
  dismiss.title = t("Dismiss");
  dismiss.setAttribute("aria-label", t("Dismiss"));
  dismiss.onclick = (ev) => {
    ev.stopPropagation();
    delete st.byUser[key];
    renderProviders(true);
  };
  head.append(dismiss);
  box.append(head);
  if (vurl) box.append(verifyLinkRow(vurl));
  row.append(box);
};
