package gui

import (
	"fmt"
	"os"
	"path/filepath"
	"testing"

	"github.com/yetone/magpie/internal/catalog"
	"github.com/yetone/magpie/internal/gateway"
	"github.com/yetone/magpie/internal/provider"
)

// Antigravity's app takes 32 of a gateway's entries, so its row says how
// many its menu takes (0xBCD18E on X) and, once every model fits, which
// are left with no effort to pick (Neo on Discord); the Codex app's takes
// 100 (#1262), and an agent with no such limit says none.
func TestModelCountSaysWhatTheAppsMenuTakes(t *testing.T) {
	home := t.TempDir()
	t.Setenv("HOME", home)
	t.Setenv("USERPROFILE", home)
	t.Setenv("XDG_CONFIG_HOME", filepath.Join(home, ".config"))
	t.Setenv("XDG_CACHE_HOME", filepath.Join(home, ".cache"))
	save := func(n int) {
		t.Helper()
		p := provider.Provider{ID: "relay", Name: "Relay", Key: "k", Chat: "http://127.0.0.1:1/v1"}
		var ms []catalog.Model
		for i := range n {
			id := fmt.Sprintf("gemini-4-m%02d", i)
			p.Models = append(p.Models, id)
			ms = append(ms, catalog.Model{ID: id, Efforts: []string{"low", "medium", "high"}})
		}
		if err := provider.Save(p); err != nil {
			t.Fatal(err)
		}
		if err := catalog.SaveLive("relay", p.Chat, ms); err != nil {
			t.Fatal(err)
		}
	}
	save(40)
	if c := modelCount("antigravity"); c.Shown != 40 || c.Menu != gateway.AntigravityMenuMax || c.Unleveled != nil {
		t.Errorf("40 models: %+v", c)
	}
	if c := modelCount("codex"); c.Menu != 100 || c.Unleveled != nil {
		t.Errorf("codex: %+v", c)
	}
	if c := modelCount("claude"); c.Menu != 0 {
		t.Errorf("claude: %+v", c)
	}
	// connected on the first, whose levels take some of the menu
	path := filepath.Join(home, ".gemini", "config", "config.json")
	os.MkdirAll(filepath.Dir(path), 0o755)
	os.WriteFile(path, []byte(`{"gateway":{"enabled":true,"apiKey":"`+gateway.TokenFor("antigravity")+`"},"models":{"defaultModelId":"relay/gemini-4-m00"}}`), 0o600)
	// the start model's three levels take two entries more than its one
	if c := modelCount("antigravity"); c.Menu != gateway.AntigravityMenuMax-2 {
		t.Errorf("connected: %+v", c)
	}
	save(20)
	c := modelCount("antigravity")
	if c.Shown != 20 || len(c.Unleveled) == 0 || c.Entries != gateway.AntigravityMenuMax {
		t.Errorf("20 models with levels: %+v", c)
	}
}
