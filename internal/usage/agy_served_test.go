package usage

import (
	"path/filepath"
	"testing"
	"time"

	"github.com/yetone/magpie/internal/sessions"
	"github.com/yetone/magpie/internal/settings"
)

func TestAgyLogRecordServedModel(t *testing.T) {
	now := time.Now().UTC().Truncate(time.Second)

	// With gen_metadata served model (family name for an effort variant): not swapped.
	r := logRecord(sessions.Call{
		Time:      now,
		Agent:     "agy",
		Session:   "s1",
		Requested: "gemini-4-neon-high",
		Model:     "gemini-4-neon",
		Tokens:    sessions.Tokens{Input: 100, Output: 50},
	})
	if r.Model != "gemini-4-neon-high" || r.Requested != "gemini-4-neon-high" || r.Served != "gemini-4-neon" {
		t.Fatalf("with served: model=%q req=%q served=%q", r.Model, r.Requested, r.Served)
	}
	if Swapped(r.Model, r.Served) {
		t.Fatalf("effort family reply %q for %q should not be marked swapped", r.Served, r.Model)
	}

	// With gen_metadata served model that is actually a different model: swapped.
	sw := logRecord(sessions.Call{
		Time:      now,
		Agent:     "agy",
		Session:   "s1",
		Requested: "gemini-4-neon-high",
		Model:     "gemini-2.5-flash",
		Tokens:    sessions.Tokens{Input: 100, Output: 50},
	})
	if sw.Served != "gemini-2.5-flash" || !Swapped(sw.Model, sw.Served) {
		t.Fatalf("different served model should be flagged swapped: model=%q served=%q", sw.Model, sw.Served)
	}

	// Transcript-only (no gen_metadata served model): Served stays empty.
	only := logRecord(sessions.Call{
		Time:    now,
		Agent:   "agy",
		Session: "s2",
		Model:   "gemini-4-neon-high",
		Tokens:  sessions.Tokens{Input: 100, Output: 50},
	})
	if only.Model != "gemini-4-neon-high" || only.Requested != "gemini-4-neon-high" || only.Served != "" {
		t.Fatalf("transcript-only: model=%q req=%q served=%q", only.Model, only.Requested, only.Served)
	}
}

// A call the Antigravity app or agy made straight to Google names no
// provider in its files: it is priced as their own subscription's calls
// are, at what the user said antigravity's model costs, and another
// agent's unnamed call isn't.
func TestDirectAntigravityCallsPricedAsTheSubscription(t *testing.T) {
	home := t.TempDir()
	t.Setenv("HOME", home)
	t.Setenv("USERPROFILE", home)
	t.Setenv("XDG_CONFIG_HOME", filepath.Join(home, ".config"))
	t.Setenv("XDG_CACHE_HOME", filepath.Join(home, ".cache"))
	in, out, cache := 3.0, 7.0, 1.0
	if err := settings.Save(settings.Settings{ModelPrices: map[string]settings.ModelPrice{
		"antigravity/made-up-model": {Input: &in, Output: &out, CacheRead: &cache, CacheWrite: &cache},
	}}); err != nil {
		t.Fatal(err)
	}
	price := Pricer()
	for agent, want := range map[string]bool{"agy": true, "antigravity": true, "kimi": false} {
		p := price(Record{Time: time.Now(), Agent: agent, Provider: UnknownProvider, Model: "made-up-model", Input: 10, Output: 5})
		if got := p != nil && p.Input == in && p.Output == out; got != want {
			t.Errorf("%s: priced %+v, want the subscription's price %v", agent, p, want)
		}
	}
}
