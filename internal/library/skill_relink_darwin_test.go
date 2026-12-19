//go:build darwin

package library

import (
	"os"
	"path/filepath"
	"testing"

	"github.com/yetone/magpie/internal/appdir"
)

// TestDarwinSkillRelinkThroughAppBundle verifies that moving from installed
// ~/.config/moepie to portable data/ beside Moepie.app on real macOS (where
// t.TempDir sits under /var -> /private/var and EvalSymlinks resolves the
// bundle executable path) cleanly relinks dangling agent and project skill
// symlinks without Own conflicts.
func TestDarwinSkillRelinkThroughAppBundle(t *testing.T) {
	h := sandbox(t)
	write(t, filepath.Join(h, ".claude", "settings.json"), "{}")
	write(t, filepath.Join(h, ".codex", "config.toml"), "")
	write(t, filepath.Join(h, ".gemini", "antigravity-cli", "settings.json"), "{}")
	write(t, filepath.Join(h, ".pi", "agent", "models.json"), "{}")
	proj := filepath.Join(h, "work", "app")
	if err := os.MkdirAll(proj, 0o755); err != nil {
		t.Fatal(err)
	}

	// Old installed library (~/.config/moepie/library/skills).
	oldCfg := appdir.Config()
	oldSkills := filepath.Join(oldCfg, "library", "skills")
	write(t, filepath.Join(oldSkills, "release-check", "SKILL.md"), "---\nname: release-check\ndescription: check\n---\nbody\n")

	l := &Library{
		Skills:   []*Skill{{Name: "release-check", Agents: []string{"claude", "codex", "agy", "pi"}}},
		Projects: []*Project{{Dir: proj, Skills: map[string][]string{"release-check": {"claude"}}, Placed: []string{".claude/skills/release-check"}}},
		Applied: map[string]*Applied{
			"claude": {Skills: []string{"release-check"}},
			"codex":  {Skills: []string{"release-check"}},
			"agy":    {Skills: []string{"release-check"}},
			"pi":     {Skills: []string{"release-check"}},
		},
	}

	links := []string{
		filepath.Join(h, ".claude", "skills", "release-check"),
		filepath.Join(h, ".codex", "skills", "release-check"),
		filepath.Join(h, ".gemini", "config", "skills", "release-check"),
		filepath.Join(h, ".pi", "agent", "skills", "release-check"),
		filepath.Join(proj, ".claude", "skills", "release-check"),
	}
	for _, p := range links {
		if err := os.MkdirAll(filepath.Dir(p), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.Symlink(filepath.Join(oldSkills, "release-check"), p); err != nil {
			t.Fatal(err)
		}
	}

	// Move to portable data/ beside Moepie.app and remove old installed config.
	bundleHolder := filepath.Join(h, "Portable")
	exe := filepath.Join(bundleHolder, "Moepie.app", "Contents", "MacOS", "moepie")
	portData := filepath.Join(bundleHolder, "data")
	write(t, exe, "")
	write(t, filepath.Join(portData, "library", "skills", "release-check", "SKILL.md"), "---\nname: release-check\ndescription: check\n---\nbody\n")
	if err := os.RemoveAll(oldCfg); err != nil {
		t.Fatal(err)
	}

	appdir.UseExecutable(exe)
	t.Cleanup(func() { appdir.UseExecutable("") })
	origExe := prevSkillsExe
	prevSkillsExe = func() (string, error) { return exe, nil }
	t.Cleanup(func() { prevSkillsExe = origExe })

	if err := l.save(); err != nil {
		t.Fatal(err)
	}

	res, err := Sync()
	if err != nil {
		t.Fatalf("Sync: %v", err)
	}
	if len(res.Problems) > 0 {
		t.Fatalf("unexpected problems after macOS bundle data move: %+v", res.Problems)
	}

	want := filepath.Join(appdir.PortableData(exe), "library", "skills", "release-check")
	for _, p := range links {
		// agy is given copies, not links (linkBlind): the dangling link
		// is replaced by magpie's marked copy of the moved skill
		if p == links[2] {
			if isLink(t, p) || !ours(p, "release-check") {
				t.Fatalf("%s isn't magpie's copy after Sync", p)
			}
			if _, err := os.Stat(filepath.Join(p, "SKILL.md")); err != nil {
				t.Fatalf("%s copy unreadable after Sync: %v", p, err)
			}
			continue
		}
		to, ok := linkAbsTarget(p)
		if !ok || (!sameLinkPath(to, want) && !sameLinkPath(realBelow(to), realBelow(want))) {
			t.Fatalf("%s -> %q (ok=%v), want %q", p, to, ok, want)
		}
		if _, err := os.Stat(filepath.Join(p, "SKILL.md")); err != nil {
			t.Fatalf("%s unreadable after Sync: %v", p, err)
		}
	}
}
