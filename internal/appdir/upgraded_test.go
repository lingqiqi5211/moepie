package appdir

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func upgrade(t *testing.T, dir, body string) {
	t.Helper()
	mkdir(t, dir)
	if err := os.WriteFile(filepath.Join(dir, UpgradedName), []byte(body), 0o600); err != nil {
		t.Fatal(err)
	}
}

// The folder a newer moepie upgraded is refused whatever its file holds: a
// file cut short or from a version not written yet is no reason to open it.
func TestUpgradedFolderIsRefused(t *testing.T) {
	const generic = "use the newer moepie to go back"
	for name, c := range map[string]struct{ body, by, back string }{
		"named":       {`{"version":"0.2.0-alpha.1","rollback":"moepie rollback","later":{"x":1}}`, "moepie 0.2.0-alpha.1 has upgraded", "with: moepie rollback"},
		"empty":       {``, "a newer moepie has upgraded", generic},
		"cut short":   {`{"version":"0.2`, "a newer moepie has upgraded", generic},
		"other types": {`{"version":2,"rollback":[]}`, "a newer moepie has upgraded", generic},
		"not a line":  {`{"version":"0.2.0\" & beep & \"","rollback":"a\nb"}`, "a newer moepie has upgraded", generic},
	} {
		t.Run(name, func(t *testing.T) {
			dir := t.TempDir()
			upgrade(t, dir, c.body)
			err := UpgradedIn(dir)
			if err == nil {
				t.Fatal("an upgraded folder was let through")
			}
			for _, want := range []string{c.by, c.back, dir} {
				if !strings.Contains(err.Error(), want) {
					t.Errorf("%q doesn't say %q", err, want)
				}
			}
		})
	}
	// a file that can't be read is still there
	dir := t.TempDir()
	mkdir(t, filepath.Join(dir, UpgradedName))
	if UpgradedIn(dir) == nil {
		t.Error("an unreadable marker was let through")
	}
	if err := UpgradedIn(t.TempDir()); err != nil {
		t.Errorf("a 0.1.x folder was refused: %v", err)
	}
	if err := UpgradedIn(filepath.Join(t.TempDir(), "none")); err != nil {
		t.Errorf("a first start was refused: %v", err)
	}
	// a path that can't be looked in may be an upgraded folder
	if err := UpgradedIn("bad\x00folder"); err == nil {
		t.Error("a folder that can't be looked in was let through")
	}
}

// Only the folder this moepie would open counts, and asking doesn't decide
// which that is: a move settled next may still change it.
func TestUpgradedChecksTheFolderInUse(t *testing.T) {
	t.Setenv("APPIMAGE", "")
	r := root(t)
	cfg := filepath.Join(r, "cfg")
	t.Setenv("XDG_CONFIG_HOME", cfg)
	exe := touch(t, filepath.Join(r, "app", "moepie"))
	data := filepath.Join(r, "app", DataName)
	mkdir(t, data)

	upgrade(t, filepath.Join(cfg, AppName), `{}`)
	if err := CheckUpgraded(exe); err != nil {
		t.Fatalf("a portable moepie was stopped by the installed folder: %v", err)
	}
	if err := WriteMode(exe, ModeInstalled); err != nil {
		t.Fatal(err)
	}
	if CheckUpgraded(exe) == nil {
		t.Fatal("the upgraded installed folder was let through")
	}
	if err := WriteMode(exe, ModePortable); err != nil {
		t.Fatal(err)
	}
	upgrade(t, data, `{}`)
	if CheckUpgraded(exe) == nil {
		t.Fatal("the upgraded portable folder was let through")
	}
}
