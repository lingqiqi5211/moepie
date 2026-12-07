package gateway

import (
	"bytes"
	"context"
	"encoding/json"
	"log"
	"maps"
	"slices"
	"sync"
	"time"

	"github.com/yetone/magpie/internal/codexcat"
	"github.com/yetone/magpie/internal/provider"
)

// The Codex app's picker shows only the models of Codex's list that a
// flag of OpenAI's names, for Codex on its built-in provider, unless Codex
// reads its list from a file (model_catalog_json): beside the ChatGPT
// sign-in it showed GPT alone, magpie's models in the list it was handed
// all the same (laddieyao on Discord). The CLI shows the whole list. So
// where the Codex app is installed, magpie writes the list it hands Codex
// into a file for Codex to read (agent.CodexDesktopList), and Codex asks
// for no list then: the backend's part of it is asked for here, with
// Codex's sign-in, and kept.

// CodexDesktopChanged is called when the backend's list for the Codex app
// changed, for the file to be written again (agent.SyncCatalogSoon).
var CodexDesktopChanged func()

// codexDeskFetch asks the backend for its list (a test's stands in).
var codexDeskFetch = provider.CodexLiveList

const (
	// codexDeskFor is how long a list the backend gave stands before it
	// is asked for again; codexDeskRetry how long after one it didn't
	codexDeskFor   = time.Hour
	codexDeskRetry = 5 * time.Minute
	codexDeskWait  = 30 * time.Second
)

var codexDesk struct {
	sync.Mutex
	body       []byte
	got, tried time.Time
	asking     bool
	// revoked: the last ask had the backend call the sign-in revoked
	// (provider.CodexListRevoked)
	revoked bool
	done    chan struct{} // closed as the ask under way ends
}

// CodexDesktopCatalog is the list a Codex beside its ChatGPT sign-in is
// handed (/backend-api/codex/models), as a file Codex reads with
// model_catalog_json: the backend's entries as it sent them, narrowed and
// set as the codex provider has them, magpie's after them. ok is false
// while the backend's list is not known: none asked for yet, or none it
// gave. That is unknown, never an empty list, and the file as it was
// stands. The backend is asked again in the background when its list is
// old, CodexDesktopChanged told when it changed.
//
// A sign-in the backend calls revoked, with no list of its from before,
// is handed Codex's last list of its own and magpie's models, as
// codexModels answers Codex then (#4308): the backend has said all it
// will for that sign-in, and without it the app's picker had none of
// magpie's models until the user signed in again.
func CodexDesktopCatalog() (b []byte, ok bool) {
	codexDesk.Lock()
	body, revoked := codexDesk.body, codexDesk.revoked
	stale := body == nil || time.Since(codexDesk.got) >= codexDeskFor
	if stale && !codexDesk.asking && time.Since(codexDesk.tried) >= codexDeskRetry {
		codexDesk.asking, codexDesk.tried = true, time.Now()
		codexDesk.done = make(chan struct{})
		go codexDeskRefresh(codexDesk.done)
	}
	codexDesk.Unlock()
	if body == nil && revoked {
		var own []any
		for _, e := range codexcat.CacheEntries() {
			own = append(own, e)
		}
		b, err := json.MarshalIndent(map[string]any{"models": codexTakeoverTwins(codexMerged(own, true))}, "", " ")
		return b, err == nil
	}
	if body == nil {
		return nil, false
	}
	// each caller's own copy: codexMerged writes into the entries
	var list struct {
		Models []any `json:"models"`
	}
	if json.Unmarshal(body, &list) != nil || len(list.Models) == 0 {
		return nil, false
	}
	b, err := json.MarshalIndent(map[string]any{"models": codexTakeoverTwins(codexMerged(list.Models, false))}, "", " ")
	if err != nil {
		return nil, false
	}
	return b, true
}

// codexTakeoverTwins adds to the Codex app's list, hidden, each of Codex's
// own models it has under the id magpie serves it by on a ChatGPT account
// (codex/<slug>), a copy of its entry. When the account runs out of its
// allowance, magpie takes Codex over and sets its model to that id
// (agent's takeOverOwn), and sets it back to the slug at the reset. The
// app keeps the app-server it started, whose list is the one this file
// held then, and it shows a model that list lacks as "Custom": the
// composer read "GPT-6.2 Astra" and "Custom" by turns as the account ran
// out and came back (realLemonawa on X, #3843). Hidden, neither is offered
// twice in the picker; the app still names the model it is set to from a
// hidden entry.
func codexTakeoverTwins(all []any) []any {
	listed := make(map[string]bool, len(all))
	for _, m := range all {
		if o, ok := m.(map[string]any); ok {
			if slug, _ := o["slug"].(string); slug != "" {
				listed[slug] = true
			}
		}
	}
	ids := map[string][]string{}
	shown, _ := provider.CatalogFor("codex")
	// shown first, then every model, as the takeover looks for its id
	for _, es := range [][]provider.Entry{shown, provider.Catalog()} {
		for _, e := range es {
			if provider.CodexOwn(e) && e.ID != "" && e.ID != e.Model && listed[e.Model] && !listed[e.ID] && !slices.Contains(ids[e.Model], e.ID) {
				ids[e.Model] = append(ids[e.Model], e.ID)
			}
		}
	}
	if len(ids) == 0 {
		return all
	}
	// after the last, as a hidden entry stands: codexMerged's FitOwn
	// numbered the list 1 to n
	n := len(all)
	last := n
	for _, m := range all[:n] {
		o, ok := m.(map[string]any)
		if !ok {
			continue
		}
		slug, _ := o["slug"].(string)
		if v, _ := o["visibility"].(string); v == "hide" {
			continue
		}
		for _, id := range ids[slug] {
			last++
			twin := maps.Clone(o)
			twin["slug"], twin["visibility"], twin["priority"] = id, "hide", last
			all = append(all, twin)
		}
	}
	return all
}

func codexDeskRefresh(done chan struct{}) {
	ctx, cancel := context.WithTimeout(context.Background(), codexDeskWait)
	defer cancel()
	b, err := codexDeskFetch(ctx)
	codexDesk.Lock()
	changed := false
	if err == nil {
		changed = !bytes.Equal(b, codexDesk.body) || codexDesk.revoked
		codexDesk.body, codexDesk.got, codexDesk.revoked = b, time.Now(), false
	} else if revoked := provider.CodexListRevoked(err); revoked != codexDesk.revoked {
		// told only where it changes what is handed out: with no list
		// from before (CodexDesktopCatalog)
		changed = codexDesk.body == nil
		codexDesk.revoked = revoked
	}
	codexDesk.asking = false
	codexDesk.Unlock()
	if err != nil {
		log.Println("codex: the ChatGPT backend's model list for the Codex app:", err)
	}
	if changed && CodexDesktopChanged != nil {
		CodexDesktopChanged()
	}
	close(done)
}
