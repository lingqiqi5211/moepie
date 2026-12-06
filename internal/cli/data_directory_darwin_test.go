//go:build darwin

package cli

import (
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/yetone/magpie/internal/appdir"
	"github.com/yetone/magpie/internal/datamove"
	"github.com/yetone/magpie/internal/settings"
	"github.com/yetone/magpie/internal/testenv"
)

// TestDarwinDataStartupThenMigrateEndToEnd runs the real macOS Main() startup
// sequence with a .app bundle executable: datamove.Start takes flock leases in
// ~/.config/moepie, ~/.cache/moepie and ~/Library/Caches/moepie, and
// settings.Migrate still carries every legacy magpie folder across.
func TestDarwinDataStartupThenMigrateEndToEnd(t *testing.T) {
	root := t.TempDir()
	home := filepath.Join(root, "home")
	testenv.SetHome(t, home)
	t.Setenv("XDG_CONFIG_HOME", "")
	t.Setenv("XDG_CACHE_HOME", "")
	t.Setenv("XDG_STATE_HOME", "")

	exe := filepath.Join(root, "Apps", "Moepie.app", "Contents", "MacOS", "moepie")
	if err := os.MkdirAll(filepath.Dir(exe), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(exe, nil, 0o755); err != nil {
		t.Fatal(err)
	}
	appdir.UseExecutable(exe)
	t.Cleanup(func() { appdir.UseExecutable("") })

	writeFile := func(p, body string) {
		t.Helper()
		if err := os.MkdirAll(filepath.Dir(p), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(p, []byte(body), 0o600); err != nil {
			t.Fatal(err)
		}
	}
	writeFile(filepath.Join(home, ".config", "magpie", "providers.json"), `{"providers":[{"id":"darwin-live"}]}`)
	writeFile(filepath.Join(home, ".cache", "magpie", "catalog.json"), `{"ok":1}`)
	writeFile(filepath.Join(home, "Library", "Caches", "magpie", "market.json"), `{"ok":2}`)
	writeFile(filepath.Join(home, "Library", "Logs", "magpie", "serve.log"), "ok-log")

	lease, err := datamove.Start(exe)
	if err != nil {
		t.Fatalf("datamove.Start: %v", err)
	}
	defer lease()

	if !settings.Migrate() {
		t.Fatal("settings.Migrate returned false after macOS datamove.Start")
	}
	if b, err := os.ReadFile(filepath.Join(home, ".config", "moepie", "providers.json")); err != nil || !strings.Contains(string(b), `"darwin-live"`) {
		t.Fatalf("providers.json lost on macOS startup: %q, %v", b, err)
	}
	if b, err := os.ReadFile(filepath.Join(home, ".cache", "moepie", "catalog.json")); err != nil || string(b) != `{"ok":1}` {
		t.Fatalf("~/.cache/moepie lost on macOS startup: %q, %v", b, err)
	}
	if b, err := os.ReadFile(filepath.Join(home, "Library", "Caches", "moepie", "market.json")); err != nil || string(b) != `{"ok":2}` {
		t.Fatalf("~/Library/Caches/moepie lost on macOS startup: %q, %v", b, err)
	}
	if b, err := os.ReadFile(filepath.Join(home, "Library", "Logs", "moepie", "serve.log")); err != nil || string(b) != "ok-log" {
		t.Fatalf("~/Library/Logs/moepie lost on macOS startup: %q, %v", b, err)
	}
}
