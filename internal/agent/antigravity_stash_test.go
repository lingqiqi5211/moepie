package agent

import (
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/yetone/magpie/internal/edit"
	"github.com/yetone/magpie/internal/gateway"
)

// magpie's gateway turned off in the file ({"enabled": false}) is still
// magpie's: connected again, or turned off from there, the user's own
// gateway, list and model come back, not what magpie had written.
func TestAntigravityTurnedOffInTheFileKeepsTheUsers(t *testing.T) {
	for _, again := range []bool{true, false} {
		home := antigravityHome(t)
		cfg := filepath.Join(home, ".gemini", "config", "config.json")
		writeFile(t, cfg, antigravityUser)
		f := antigravity(home).Field("model")
		if err := f.Set("magpie/anth/claude-sonnet-5"); err != nil {
			t.Fatal(err)
		}
		if err := edit.SetJSON(cfg, edit.KV{Path: "gateway.enabled", Value: false}); err != nil {
			t.Fatal(err)
		}
		if again {
			if err := f.Set("magpie/anth/claude-sonnet-5"); err != nil {
				t.Fatal(err)
			}
			if !newAgyFile(cfg).wired() {
				t.Fatalf("not on again:\n%s", readFile(cfg))
			}
		}
		if err := f.Set(""); err != nil {
			t.Fatal(err)
		}
		if !sameJSON(readFile(cfg), json.RawMessage(antigravityUser)) {
			t.Errorf("connected again %v: not as it was:\n%s", again, readFile(cfg))
		}
	}
}

// A config.json caught while the app writes it, cut short or emptied, has
// nothing to stash: what is stashed of the user's stays for when it is
// whole.
func TestAntigravityHalfWrittenFileKeepsTheStash(t *testing.T) {
	for _, half := range []string{`{"caCertPath": "/etc/ss`, ""} {
		home := antigravityHome(t)
		cfg := filepath.Join(home, ".gemini", "config", "config.json")
		writeFile(t, cfg, antigravityUser)
		a := antigravity(home)
		if err := a.Field("model").Set("magpie/anth/claude-sonnet-5"); err != nil {
			t.Fatal(err)
		}
		whole := readFile(cfg)
		writeFile(t, cfg, half)
		if err := a.Sync(); (err == nil) != (half == "") {
			t.Errorf("%q: sync says %v", half, err)
		}
		writeFile(t, cfg, whole)
		if err := a.Field("model").Set(""); err != nil {
			t.Fatal(err)
		}
		if !sameJSON(readFile(cfg), json.RawMessage(antigravityUser)) {
			t.Errorf("%q: not as it was:\n%s", half, readFile(cfg))
		}
	}
}

// Turned off with settings.json alone on magpie (config.json held for
// agy), the user's own start model in config.json stays.
func TestAntigravityOffLeavesTheHeldFile(t *testing.T) {
	home := antigravityHome(t)
	cfg := filepath.Join(home, ".gemini", "config", "config.json")
	f := antigravity(home).Field("model")
	if err := f.Set("magpie/anth/claude-sonnet-5"); err != nil {
		t.Fatal(err)
	}
	writeFile(t, cfg, antigravityUser)
	if err := f.Set(""); err != nil {
		t.Fatal(err)
	}
	if readFile(cfg) != antigravityUser {
		t.Errorf("the file magpie wasn't in changed:\n%s", readFile(cfg))
	}
	if newAgyFile(filepath.Join(home, ".antigravity", "settings.json")).ours() {
		t.Error("settings.json still on magpie")
	}
}

// Turned off on this machine's row while the distro is stopped, the app in
// WSL mode is off magpie once the distro runs again, its relay stopped;
// it stayed on magpie with the row saying off.
func TestAntigravityWSLOffWaitsForTheDistro(t *testing.T) {
	home := antigravityHome(t)
	state, cfg := antigravityWSLMode(t, "file:.antigravity-server/bin/*/language_server\n")
	relays := fakeAgyRelay(t, "")
	f := antigravity(home).Field("model")
	writeFile(t, state, `{"distro":"Ubuntu"}`)
	if err := f.Set("magpie/anth/claude-sonnet-5"); err != nil {
		t.Fatal(err)
	}
	if on, _, _ := gatewayIn(cfg); on != "true" {
		t.Fatalf("not followed:\n%s", readFile(cfg))
	}
	StopFakeWSL("Ubuntu")
	if err := f.Set(""); err != nil {
		t.Fatal(err)
	}
	if on, _, _ := gatewayIn(cfg); on != "true" {
		t.Fatal("a stopped distro's file written")
	}
	if _, ok := antigravityWSLPending("Ubuntu"); !ok {
		t.Fatal("the pick isn't kept for the distro")
	}
	StartFakeWSL("Ubuntu")
	if done, err := antigravityFollowWSL(false, ""); !done || err != nil {
		t.Fatalf("%v %v", done, err)
	}
	if on, _, _ := gatewayIn(cfg); on == "true" {
		t.Fatalf("still on magpie once the distro runs:\n%s", readFile(cfg))
	}
	if _, ok := antigravityWSLPending("Ubuntu"); ok {
		t.Error("the pick is kept after it was made")
	}
	stop := "Ubuntu " + gateway.Port() + "  " + antigravityRelayFile
	if last := (*relays)[len(*relays)-1]; last != stop {
		t.Errorf("the relay wasn't stopped: %q", strings.Join(*relays, "; "))
	}
	// and not by itself put on again
	if _, err := antigravityFollowWSL(false, ""); err != nil {
		t.Fatal(err)
	}
	if on, _, _ := gatewayIn(cfg); on == "true" {
		t.Error("the watch put it on again")
	}
	if _, err := os.Stat(cfg); err != nil {
		t.Error(err)
	}
}
