package gateway

import (
	"fmt"
	"net/http"
	"strings"

	"github.com/yetone/magpie/internal/provider"
	"github.com/yetone/magpie/internal/settings"
)

// Antigravity CLI's subagents (invoke_subagent's flash, pro and flash_lite)
// and its swarm's workers name only agy's own models, never a custom one: swarm turns a
// custom model's name away ("unknown model … name one of" agy's list, agy
// 1.5.19), and the tiers are agy's. On magpie's launch (GEMINI_API_KEY,
// GOOGLE_GEMINI_BASE_URL) they reach magpie's gateway by their Gemini
// names (gemini-3.8-flash, gemini-4-argon, gemini-4-hydrogen …), which
// only a provider serving that name took, else 404 (songlairui on X).
// settings.AgySubagentModel is the model magpie puts them on instead, read
// on each request (gateway agySubagentPick), so agy needn't restart.

// AgySubagentModel is the model agy's requests for its own models are put
// on, "" for the one they ask. A provider renamed since it was set is
// named by its new id (RenamedRef), as Desktop's subagent model is.
func AgySubagentModel() string {
	id := strings.TrimSpace(settings.Load().AgySubagentModel)
	if id == "" {
		return ""
	}
	return provider.RenamedRef(id)
}

// SetAgySubagentModel puts agy's subagents and swarm workers on id, a
// model or routing group of magpie's (provider/model, group/<id>); ""
// leaves them on the model they ask for. One magpie doesn't serve now is
// kept, as Desktop's is (SetDesktopSubagentModel); a bare name is refused.
func SetAgySubagentModel(id string) error {
	id = strings.TrimSpace(id)
	if pid, model, ok := strings.Cut(id, "/"); id != "" && (!ok || pid == "" || model == "") {
		return fmt.Errorf("Antigravity CLI's subagents can't be put on %q: pick one of magpie's models (provider/model)", id)
	}
	s := settings.Load()
	if s.AgySubagentModel == id {
		return nil
	}
	s.AgySubagentModel = id
	if err := settings.Save(s); err != nil {
		return err
	}
	provider.Changed()
	return nil
}

// agySubagentPick is what is done with the model of an Antigravity CLI
// request: nil unless it names one of agy's own Gemini models and a model
// is set for agy's subagents (AgySubagentModel). On magpie's
// launch agy's lead is on a custom model, whose name is magpie's id
// (provider/model); its subagents' tiers and swarm
// workers can name only agy's built-in models, which reach the gateway
// by their bare Gemini names (gemini-3.8-flash for flash, gemini-4-argon
// for pro, a swarm worker's gemini-4-hydrogen …, agy 1.5.19), the level
// a swarm model's name carries sent as its thinkingLevel. Those go on the
// model set, their level with them. A lead the user put on one of agy's
// own models with /model goes there too: its requests read the same.
// named is the catalog id asked for, resolved where it would go now; a
// model set that is disabled, not served or not the gateway key's leaves
// the request as asked, and the pick says why, as Desktop's does
// (desktopSubagentPick). The cheap checks come first: another agent's
// request, or agy's on a magpie model, reads no settings.
func agySubagentPick(r *http.Request, agent string, proto provider.Protocol, named, resolved string) *SubagentPick {
	if agent != "agy" || proto != provider.Gemini || !agyOwnModel(named) {
		return nil
	}
	to := AgySubagentModel()
	if to == "" || to == named || to == resolved {
		return nil
	}
	pick := &SubagentPick{Asked: named, To: to}
	if _, off := idOff(to); off {
		pick.Kept = "it is disabled in magpie"
		return pick
	}
	if why := provider.DesktopSubagentUnserved(to); why != "" {
		pick.Kept = why
		return pick
	}
	if who, held := keyHolds(r); held {
		g, ms, isGroup := provider.FindGroup(to)
		p, model, ok := provider.Resolve(to)
		if isGroup && !groupAllowed(who, g, ms) || !isGroup && (!ok || !modelAllowed(who, p, model)) {
			pick.Kept = "the gateway key may not use it"
		}
	}
	return pick
}

// agyOwnModel says name is one of agy's own models as its requests name
// them: a bare Gemini name, never a custom model of magpie's, whose name
// is provider/model.
func agyOwnModel(name string) bool {
	name = strings.TrimPrefix(name, "models/")
	return strings.HasPrefix(strings.ToLower(name), "gemini-") && !strings.Contains(name, "/")
}
