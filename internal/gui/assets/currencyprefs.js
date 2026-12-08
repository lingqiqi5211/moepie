// Settings › Usage › Currency and Advanced's Allowance card details.
// app.js imports this when Settings draws its usage prefs (renderTrayUsage),
// so it weighs nothing on the core.

window.currencyPrefs = function currencyPrefs(s, keep) {
  $("#currencySegs").replaceChildren(segs(CURRENCIES.map(([id, name]) => [id, t(name)]), s.currency || "usd", (v) => savePrefs({ ...keep, currency: v })));
  cardDetailsPref(s, keep);
  const rate = s.fx?.rate;
  const currencySub = $("#currencySub");
  currencySub.textContent = t("What a cost — the Usage page's, the tray panel's, the TUI's and the CLI's — is shown as; a vendor's own balance, already in its own currency, is never converted");
  currencySub.title = rate ? t("1 USD = {rate} CNY{when}", { rate: rate.toFixed(2), when: s.fx.at ? " · " + (s.fx.stale ? t("last fetched {when}", { when: syncWhen(s.fx.at) }) : t("fetched {when}", { when: syncWhen(s.fx.at) })) : "" }) : "";
};

// what an allowance card shows beside a window's reset time, which always
// stays, and its row of resets (settings.CardHide): every part ticked unless
// taken off; seldom changed, so under Advanced, open when one is off
const CARD_PARTS = [["pace", "Pace number"], ["whole", "Whole-window estimate"], ["cost", "Whole-window API price"], ["resets", "Resets"]];
function cardDetailsPref(s, keep) {
  const hide = s.cardHide || [], shown = CARD_PARTS.filter(([v]) => !hide.includes(v)).map(([v]) => v);
  const b = el("button", "proto pick" + (hide.length ? " set" : ""));
  b.type = "button";
  const words = shown.length === CARD_PARTS.length ? t("All") : !shown.length ? t("Reset time only")
    : shown.map((v) => t(CARD_PARTS.find(([p]) => p === v)[1])).join(" · ");
  b.append(el("span", "", words), svg(CHEV, 11, 1.6));
  b.title = words; // the whole list, where a narrow row ends it in …
  b.onclick = (e) => {
    e.stopPropagation();
    if (b.classList.contains("open")) return closeProtoMenu();
    openProtoMenu(b, CARD_PARTS.map(([v, name]) => ({ v, name, note: "" })), shown, (on) => {
      savePrefs({ ...keep, cardHide: CARD_PARTS.map(([v]) => v).filter((v) => !on.includes(v)) });
    }, "Shown on the cards");
  };
  $("#cardDetailsPick").replaceChildren(b);
  if (hide.length) $("#usageMore").open = true;
}
