// Settings › General › Advanced, drawn by app.js's renderSettings through
// modDraw, so it weighs nothing on the core.

// the Settings row's name says enough on its own (1ooogle on X): a line
// under Provider in model names only for an agent it changes nothing in
window.sayNoNamesInSettings = function sayNoNamesInSettings() {
  const who = $("#plainNamesSegs").parentElement.querySelector(".who"), said = noNamesSaid();
  who.querySelector(".no-names")?.remove();
  if (said) who.append(el("div", "sub no-names", said));
};

window.drawGeneralMore = function drawGeneralMore(s) {
  sayNoNamesInSettings();
  // Model IDs as names (#8645): the agents' lists name each model by the
  // id it is asked for by, "openai/sol", a name the user gave as they
  // wrote it (provider.SuffixID). It is set over Provider in model names,
  // which keeps its choice for when this is off again, and a pick there
  // turns this off. Gone with that row in gateway mode.
  const ids = suffixMode(s) === "id";
  $("#idNamesRow").hidden = gatewayMode;
  $("#idNamesSegs").replaceChildren(segs([["off", t("Off")], ["on", t("On")]], ids ? "on" : "off", (v) =>
    writingPrefs(api("settings/plain-names", { mode: v === "on" ? "id" : suffixMode({ ...s, idNames: false, providerFirst: false }) }))
      .then((ns) => { prefs = state.settings = ns; renderSettings(); redrawSuffix(); })
      .catch(settingsErr)));
  // Provider before model names (Sinian__ on X): "DeepSeek · DeepSeek V4",
  // so an agent's picker sorting by name keeps each provider's together
  // (provider.SuffixFirst); set over Provider in model names as IDs are,
  // and the two turn each other off
  const first = suffixMode(s) === "first";
  $("#firstNamesRow").hidden = gatewayMode;
  $("#firstNamesSegs").replaceChildren(segs([["off", t("Off")], ["on", t("On")]], first ? "on" : "off", (v) =>
    writingPrefs(api("settings/plain-names", { mode: v === "on" ? "first" : suffixMode({ ...s, idNames: false, providerFirst: false }) }))
      .then((ns) => { prefs = state.settings = ns; renderSettings(); redrawSuffix(); })
      .catch(settingsErr)));
  $("#generalMore").hidden = gatewayMode;
  if ((ids || first) && !gatewayMode) $("#generalMore").open = true;
};
