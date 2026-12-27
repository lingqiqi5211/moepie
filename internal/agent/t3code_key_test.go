package agent

import (
	"encoding/json"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	"github.com/yetone/magpie/internal/access"
	"github.com/yetone/magpie/internal/edit"
	"github.com/yetone/magpie/internal/provider"
)

// T3 Code gives its Codex instance's launch arguments to Codex on its
// command line, which every account on the computer reads with ps: while
// the key is a secret (e.g. a sharing key for a gateway beyond loopback),
// Codex reads it from its instance's environment (env_key). Off again, the
// arguments return as they were, and variables of the user's own stay.
func TestT3CodeKeyOnNoCommandLine(t *testing.T) {
	home := syncHome(t)
	t.Setenv("T3CODE_HOME", "")
	t.Setenv("MAGPIE_ADDR", "")
	setPort(t, 3591)
	if err := provider.Save(provider.Provider{ID: "resp", Name: "Resp", Key: "k", Responses: "http://127.0.0.1:1/v1", Models: []string{"gpt-5.5"}}); err != nil {
		t.Fatal(err)
	}
	path := filepath.Join(home, ".t3", "userdata", "settings.json")
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, []byte(`{}`), 0o600); err != nil {
		t.Fatal(err)
	}
	a := t3code(home)
	if err := a.Field("provider").Set(magpieID); err != nil {
		t.Fatal(err)
	}
	type variable struct {
		Name  string `json:"name"`
		Value string `json:"value"`
	}
	type instance struct {
		Environment []variable `json:"environment"`
		Config      struct {
			LaunchArgs string `json:"launchArgs"`
		} `json:"config"`
	}
	read := func(key string) (out instance) {
		t.Helper()
		raw, ok := edit.GetJSON(path, key)
		if !ok {
			t.Fatalf("no %s in %s", key, readFile(path))
		}
		if err := json.Unmarshal([]byte(raw), &out); err != nil {
			t.Fatal(err)
		}
		return out
	}
	value := func(i instance, name string) string {
		for _, v := range i.Environment {
			if v.Name == name {
				return v.Value
			}
		}
		return ""
	}
	// a variable of the user's own on the Codex instance
	mine := map[string]any{"name": "HTTPS_PROXY", "value": "http://127.0.0.1:9", "sensitive": false}
	if err := edit.SetJSON(path, edit.KV{Path: t3CodexInstance + ".environment", Value: []any{mine}}); err != nil {
		t.Fatal(err)
	}
	sync := func(when string) {
		t.Helper()
		if err := a.Sync(); err != nil {
			t.Fatalf("%s: %v", when, err)
		}
		if why := a.Check(); why != "" || !a.Wired() {
			t.Errorf("%s: wired %v, check %q", when, a.Wired(), why)
		}
		if value(read(t3CodexInstance), "HTTPS_PROXY") == "" {
			t.Errorf("%s: %s lost the user's variable", when, t3CodexInstance)
		}
		at := readFile(path)
		if err := a.Sync(); err != nil || readFile(path) != at {
			t.Errorf("%s: another sync writes again (%v):\n%s\n%s", when, err, at, readFile(path))
		}
	}
	sync("before")
	codex := read(t3CodexInstance)

	t.Setenv("MAGPIE_ADDR", "172.23.80.1:3591")
	if err := access.ConfigureLAN(true, false); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { access.ConfigureLAN(false, false) })
	k := access.LANSecret()
	sync("on")
	x := read(t3CodexInstance)
	if x.Config.LaunchArgs == "" || strings.Contains(x.Config.LaunchArgs, k) {
		t.Errorf("on: Codex's command line: %s", x.Config.LaunchArgs)
	}
	over := t3Overrides(t, x.Config.LaunchArgs)
	if _, ok := over["model_providers.magpie.experimental_bearer_token"]; ok || over["model_providers.magpie.env_key"] != t3TOML(t3KeyVar) || value(x, t3KeyVar) != k {
		t.Errorf("on: Codex takes its key from %v, %q in its environment", over, value(x, t3KeyVar))
	}

	t.Setenv("MAGPIE_ADDR", "")
	sync("off")
	x = read(t3CodexInstance)
	if x.Config.LaunchArgs != codex.Config.LaunchArgs {
		t.Errorf("off: launch arguments\n%s\nwere\n%s", x.Config.LaunchArgs, codex.Config.LaunchArgs)
	}
	if !slices.Equal(x.Environment, codex.Environment) || strings.Contains(readFile(path), k) {
		t.Errorf("off: the key is left:\n%s", readFile(path))
	}
	// magpie's variable goes with the last of the environment
	t.Setenv("MAGPIE_ADDR", "172.23.80.1:3591")
	if err := edit.SetJSON(path, edit.KV{Path: t3CodexInstance + ".environment", Value: []any{}}); err != nil {
		t.Fatal(err)
	}
	if err := a.Sync(); err != nil || value(read(t3CodexInstance), t3KeyVar) != k {
		t.Fatalf("on again: %v\n%s", err, readFile(path))
	}
	t.Setenv("MAGPIE_ADDR", "")
	if err := a.Sync(); err != nil {
		t.Fatal(err)
	}
	if raw, ok := edit.GetJSON(path, t3CodexInstance+".environment"); ok {
		t.Errorf("off again: environment %s", raw)
	}
}
