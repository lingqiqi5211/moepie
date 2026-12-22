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

// TestDataStartupDoesNotBlockLegacyConfigMigrate verifies the real Main()
// sequence: datamove.Start acquires its .moepie-runtime leases first, and
// startUp's settings.Migrate must still carry ~/.config/magpie and
// ~/.cache/magpie into the new moepie directories.
func TestDataStartupDoesNotBlockLegacyConfigMigrate(t *testing.T) {
	r := t.TempDir()
	home := filepath.Join(r, "home")
	testenv.SetHome(t, home)
	cfg := filepath.Join(r, "cfg")
	cache := filepath.Join(r, "cache")
	t.Setenv("XDG_CONFIG_HOME", cfg)
	t.Setenv("XDG_CACHE_HOME", cache)
	t.Setenv("XDG_STATE_HOME", filepath.Join(r, "state"))
	t.Setenv("LOCALAPPDATA", filepath.Join(r, "local"))
	t.Setenv("APPDATA", filepath.Join(r, "roaming"))
	t.Setenv("APPIMAGE", "")

	exe := filepath.Join(r, "bin", "moepie")
	if err := os.MkdirAll(filepath.Dir(exe), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(exe, nil, 0o755); err != nil {
		t.Fatal(err)
	}
	appdir.UseExecutable(exe)
	t.Cleanup(func() { appdir.UseExecutable("") })

	if err := os.MkdirAll(filepath.Join(cfg, "magpie"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(cfg, "magpie", "providers.json"), []byte(`{"providers":[{"id":"kept"}]}`), 0o600); err != nil {
		t.Fatal(err)
	}
	if err := os.MkdirAll(filepath.Join(cache, "magpie"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(cache, "magpie", "catalog.json"), []byte(`{"ok":true}`), 0o600); err != nil {
		t.Fatal(err)
	}

	lease, err := datamove.Start(exe)
	if err != nil {
		t.Fatalf("datamove.Start: %v", err)
	}
	defer lease()

	if !settings.Migrate() {
		t.Fatal("settings.Migrate returned false after datamove.Start created .moepie-runtime")
	}
	if b, err := os.ReadFile(filepath.Join(cfg, "moepie", "providers.json")); err != nil || !strings.Contains(string(b), `"kept"`) {
		t.Fatalf("providers.json lost after startup: %q, %v", b, err)
	}
	if b, err := os.ReadFile(filepath.Join(cache, "moepie", "catalog.json")); err != nil || string(b) != `{"ok":true}` {
		t.Fatalf("cache catalog.json lost after startup: %q, %v", b, err)
	}
}

func TestNeedsData(t *testing.T) {
	for _, args := range [][]string{nil, {"mcp", "image"}, {"claude-mcp-helper"}, {"serve"}, {"web"}, {"tui"}, {"app"}, {"tool", "image"}, {"daemon", "start"}, {"data-directory", "status"}, {"agy", "run", "--help"}} {
		if !needsData(args) {
			t.Errorf("business entry bypasses startup: %v", args)
		}
	}
	for _, args := range [][]string{{"--help"}, {"version"}, {"serve", "--help"}, {"help"}} {
		if needsData(args) {
			t.Errorf("usage creates application files: %v", args)
		}
	}
}

// What an agent runs for its whole session takes no lease, which would keep
// a move waiting on it; whatever serves or writes magpie's data does.
func TestLeaseFree(t *testing.T) {
	for _, args := range [][]string{{"mcp", "image"}, {"claude-mcp-helper"}, {"statusline"}, {"tool", "image"}, {"healthcheck"}} {
		if !leaseFree(args) {
			t.Errorf("agent helper holds a lease: %v", args)
		}
	}
	for _, args := range [][]string{{"serve"}, {"web"}, {"tui"}, {"app"}, {"gui"}, {"daemon", "start"}} {
		if leaseFree(args) {
			t.Errorf("data writer starts without a lease: %v", args)
		}
	}
}

func TestWindowEntry(t *testing.T) {
	if !hasGUI {
		if windowEntry(nil) {
			t.Fatal("a build without a window shows a dialog")
		}
		return
	}
	for _, args := range [][]string{nil, {"app"}, {"gui", "settings"}, {"tray"}, {"magpie://open"}, {"-Embedding"}} {
		if !windowEntry(args) {
			t.Errorf("window start fails silently: %v", args)
		}
	}
	for _, args := range [][]string{{"serve"}, {"tui"}, {"mcp"}} {
		if windowEntry(args) {
			t.Errorf("terminal command shows a dialog: %v", args)
		}
	}
}

// A data folder a newer moepie has upgraded is left exactly as it is by
// every command that would read or write it, the move's own included; what
// needs no data still answers.
func TestUpgradedDataIsLeftAlone(t *testing.T) {
	r := t.TempDir()
	testenv.SetHome(t, filepath.Join(r, "home"))
	t.Setenv("XDG_CONFIG_HOME", filepath.Join(r, "cfg"))
	t.Setenv("XDG_CACHE_HOME", filepath.Join(r, "cache"))
	t.Setenv("LOCALAPPDATA", filepath.Join(r, "local"))
	t.Setenv("APPIMAGE", "")
	dir := filepath.Join(r, "cfg", appdir.AppName)
	if err := os.MkdirAll(dir, 0o700); err != nil {
		t.Fatal(err)
	}
	for name, body := range map[string]string{"providers.json": `{"format":2}`, appdir.UpgradedName: `{"version":"0.2.0","rollback":"moepie rollback"}`} {
		if err := os.WriteFile(filepath.Join(dir, name), []byte(body), 0o600); err != nil {
			t.Fatal(err)
		}
	}
	files := func() string {
		var b strings.Builder
		err := filepath.WalkDir(r, func(p string, d os.DirEntry, err error) error {
			if err != nil {
				return err
			}
			b.WriteString(p)
			if !d.IsDir() {
				body, err := os.ReadFile(p)
				if err != nil {
					return err
				}
				b.Write(body)
			}
			b.WriteByte('\n')
			return nil
		})
		if err != nil {
			t.Fatal(err)
		}
		return b.String()
	}
	before := files()
	// no window entry: its dialog would wait for a click
	for _, args := range [][]string{{"serve"}, {"web"}, {"tui"}, {"daemon", "start"}, {"mcp", "image"}, {"statusline"}, {"healthcheck"}, {"agy", "run", "--help"},
		{"uninstall", "--data-after"}, {"data-directory", "status"}, {"data-directory", "cancel"}, {"data-directory", "migrate"}} {
		err := dataStartup(args)
		if processDataLease != nil {
			processDataLease()
			processDataLease = nil
		}
		if err == nil || !strings.Contains(err.Error(), "moepie rollback") {
			t.Errorf("%v opened a newer moepie's data: %v", args, err)
		}
	}
	for _, args := range [][]string{{"version"}, {"licenses"}, {"help"}, {"--help"}, {"serve", "--help"}} {
		if err := dataStartup(args); err != nil {
			t.Errorf("%v needs no data: %v", args, err)
		}
		// the whole command, its start-up moves included
		if _, err := printed(t, func() error { return run(args) }); err != nil {
			t.Errorf("%v: %v", args, err)
		}
	}
	if after := files(); after != before {
		t.Errorf("files changed:\n%s\nwere:\n%s", after, before)
	}
}
