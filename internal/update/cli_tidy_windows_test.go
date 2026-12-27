package update

import (
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

// tidyPath stands in for the user's PATH in the registry, v, which the
// terminals read too, and for what tells Explorer.
func tidyPath(t *testing.T, exe, downloads string, v *string) {
	t.Helper()
	wasCom, wasExe, wasShells, wasShell := comLauncher, cliExe, cliShells, cliShellPath
	wasGet, wasSet, wasTell, wasLand := userPath, setUserPath, tellExplorer, landingFolder
	t.Cleanup(func() {
		comLauncher, cliExe, cliShells, cliShellPath = wasCom, wasExe, wasShells, wasShell
		userPath, setUserPath, tellExplorer, landingFolder = wasGet, wasSet, wasTell, wasLand
	})
	comLauncher = []byte("MZ launcher")
	cliExe = func() (string, error) { return exe, nil }
	cliShells = func() []cliShell { return []cliShell{{Name: "cmd", Default: true}} }
	cliShellPath = func(string) []string { return strings.Split(*v, ";") }
	userPath = func() (string, error) { return *v, nil }
	setUserPath = func(nv string) error { *v = nv; return nil }
	tellExplorer = func() {}
	landingFolder = func(dir string) bool { return samePath(dir, downloads) }
	t.Setenv("PATH", downloads+";"+os.Getenv("PATH"))
}

// Downloads, put on PATH by an Add before comDir, comes off it when asked,
// and the magpie still there goes on working from a folder of its own.
func TestTidyTakesDownloadsOffPath(t *testing.T) {
	f := newDownloadFixture(t)
	path := f.downloads + `;C:\tools;%NODE%\bin`
	tidyPath(t, f.exe, f.downloads, &path)
	if _, err := writeCom(comLauncher, f.downloads, f.exe); err != nil {
		t.Fatal(err)
	}
	v := ReadCLI()
	if len(v.Open) != 1 || v.Open[0] != f.downloads || !v.Ours {
		t.Fatalf("before: open %q, ours %v, want %q and this app", v.Open, v.Ours, f.downloads)
	}
	v, err := TidyCLI()
	if err != nil {
		t.Fatal(err)
	}
	own := filepath.Dir(f.to)
	if want := own + `;C:\tools;%NODE%\bin`; path != want {
		t.Errorf("PATH is %q, want %q", path, want)
	}
	if len(v.Open) != 0 || !v.Ours || !samePath(v.Command, filepath.Join(own, comName)) {
		t.Errorf("after: open %q, a terminal's magpie %q (this app: %v)", v.Open, v.Command, v.Ours)
	}
	for _, d := range strings.Split(os.Getenv("PATH"), ";") {
		if samePath(d, f.downloads) {
			t.Error("what magpie starts still looks in Downloads")
		}
	}
}

// One installed since keeps its folder on PATH, and only Downloads goes.
func TestTidyOfAnInstalledMagpie(t *testing.T) {
	f := newDownloadFixture(t)
	own := filepath.Dir(f.to)
	if err := os.MkdirAll(own, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(f.to, []byte("MZ installed"), 0o755); err != nil {
		t.Fatal(err)
	}
	path := own + ";" + f.downloads + `;C:\tools`
	tidyPath(t, f.to, f.downloads, &path)
	v, err := TidyCLI()
	if err != nil {
		t.Fatal(err)
	}
	if want := own + `;C:\tools`; path != want || !v.Ours {
		t.Errorf("PATH is %q (this app: %v), want %q", path, v.Ours, want)
	}
}

// A PATH with no landing folder is not written; when PATH can't be read,
// ReadCLI still answers without failing, while TidyCLI returns the error
// and leaves PATH alone.
func TestTidyWritesNothingItNeedNot(t *testing.T) {
	f := newDownloadFixture(t)
	path := `C:\tools`
	tidyPath(t, f.exe, f.downloads, &path)
	setUserPath = func(nv string) error { t.Errorf("PATH was written: %q", nv); return nil }
	if _, err := TidyCLI(); err != nil {
		t.Error(err)
	}
	userPath = func() (string, error) { return "", errors.New("denied") }
	if v := ReadCLI(); len(v.Open) != 0 {
		t.Errorf("ReadCLI open = %q, want empty on read error", v.Open)
	}
	if _, err := TidyCLI(); err == nil || !strings.Contains(err.Error(), "denied") {
		t.Errorf("TidyCLI err = %v, want read error", err)
	}
}

// When this app's magpie command lives in a landing folder being removed
// and cannot be moved elsewhere (another copy is already installed at the
// target folder, or this build has no launcher), TidyCLI returns an error
// and leaves PATH unchanged instead of breaking the command.
func TestTidyRefusesToBreakCommandWhenItCannotMove(t *testing.T) {
	t.Run("target already has installed copy", func(t *testing.T) {
		f := newDownloadFixture(t)
		own := filepath.Dir(f.to)
		if err := os.MkdirAll(own, 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(f.to, []byte("MZ installed"), 0o755); err != nil {
			t.Fatal(err)
		}
		want := f.downloads + `;C:\tools`
		path := want
		tidyPath(t, f.exe, f.downloads, &path)
		if _, err := writeCom(comLauncher, f.downloads, f.exe); err != nil {
			t.Fatal(err)
		}
		setUserPath = func(nv string) error { t.Errorf("PATH was written: %q", nv); return nil }
		if v := ReadCLI(); !v.Ours || len(v.Open) != 1 {
			t.Fatalf("before: ours=%v open=%q", v.Ours, v.Open)
		}
		if _, err := TidyCLI(); err == nil {
			t.Fatal("TidyCLI succeeded although command could not move")
		}
		if path != want {
			t.Errorf("PATH changed to %q, want %q", path, want)
		}
	})

	t.Run("build without launcher", func(t *testing.T) {
		f := newDownloadFixture(t)
		want := f.downloads + `;C:\tools`
		path := want
		tidyPath(t, f.exe, f.downloads, &path)
		comLauncher = nil
		if _, err := writeShim(f.exe); err != nil {
			t.Fatal(err)
		}
		setUserPath = func(nv string) error { t.Errorf("PATH was written: %q", nv); return nil }
		if v := ReadCLI(); !v.Ours || len(v.Open) != 1 {
			t.Fatalf("before: ours=%v open=%q", v.Ours, v.Open)
		}
		if _, err := TidyCLI(); err == nil {
			t.Fatal("TidyCLI succeeded although build has no launcher")
		}
		if path != want {
			t.Errorf("PATH changed to %q, want %q", path, want)
		}
	})

	t.Run("quoted landing entry when command cannot move", func(t *testing.T) {
		f := newDownloadFixture(t)
		want := `"` + f.downloads + `";C:\tools`
		path := want
		tidyPath(t, f.exe, f.downloads, &path)
		comLauncher = nil
		if _, err := writeShim(f.exe); err != nil {
			t.Fatal(err)
		}
		setUserPath = func(nv string) error { t.Errorf("PATH was written: %q", nv); return nil }
		if v := ReadCLI(); !v.Ours || len(v.Open) != 1 {
			t.Fatalf("before: ours=%v command=%q open=%q", v.Ours, v.Command, v.Open)
		}
		if _, err := TidyCLI(); err == nil {
			t.Fatal("TidyCLI succeeded although quoted landing command could not move")
		}
		if path != want {
			t.Errorf("PATH changed to %q, want %q", path, want)
		}
	})
}

// Downloads and the Desktop are named as PATH has them, quoted or by a
// variable; the home folder, one inside Downloads and a temporary one
// aren't them.
func TestLandingFolders(t *testing.T) {
	home := t.TempDir()
	t.Setenv("USERPROFILE", home)
	for d, want := range map[string]bool{
		`%USERPROFILE%\Downloads`:        true,
		`"` + home + `\Desktop"`:         true,
		home + `\Downloads\`:             true,
		home:                             false,
		home + `\Downloads\tool`:         false,
		filepath.Join(os.TempDir(), "x"): false,
		`Downloads`:                      false,
		`%LOCALAPPDATA%\Programs\magpie`: false,
	} {
		if got := landing(d); got != want {
			t.Errorf("landing(%q) = %v, want %v", d, got, want)
		}
	}
}
