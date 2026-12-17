package library

import (
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	"github.com/yetone/magpie/internal/appdir"
)

// Moving moepie's data directory (e.g. ~/.config/moepie → E:/AI/moepie/data/)
// deletes the old source folder, leaving every external agent and project
// skill symlink dangling. Sync and RelinkMovedSkills must recognize those
// broken links as moepie's own (both with SkillsDir recorded and when
// upgrading from an older library.json without SkillsDir), relink enabled
// skills to the new library/skills directory without Own conflicts or backup
// clutter, unlink disabled/unticked ones, and never touch user-owned folders
// or external symlinks.
func TestSyncRelinksBrokenSkillLinksAfterDataDirMove(t *testing.T) {
	h := sandbox(t)
	// Seed Claude, Codex, Antigravity (AGY) and Pi so all four are detected targets.
	// Gemini has no config file here (simulating a gone/held agent that still
	// holds an earlier symlink in ~/.gemini/skills).
	write(t, filepath.Join(h, ".claude", "settings.json"), "{}")
	write(t, filepath.Join(h, ".codex", "config.toml"), "")
	write(t, filepath.Join(h, ".gemini", "antigravity-cli", "settings.json"), "{}")
	write(t, filepath.Join(h, ".pi", "agent", "models.json"), "{}")

	// Seed a project with a skill placed in .claude/skills.
	proj := filepath.Join(h, "work", "repo")
	if err := os.MkdirAll(proj, 0o755); err != nil {
		t.Fatal(err)
	}

	// Start in installed mode (~/.config/moepie) with two skills:
	//   - "release-check": enabled for claude, codex, agy, pi and the project
	//   - "disabled-skill": originally linked to pi, then turned OffHere
	oldCfg := appdir.Config()
	oldSkills := filepath.Join(oldCfg, "library", "skills")
	write(t, filepath.Join(oldSkills, "release-check", "SKILL.md"), "---\nname: release-check\ndescription: check\n---\nbody\n")
	write(t, filepath.Join(oldSkills, "disabled-skill", "SKILL.md"), "---\nname: disabled-skill\ndescription: off\n---\nbody\n")

	l := &Library{
		Skills: []*Skill{
			{Name: "release-check", Agents: []string{"claude", "codex", "agy", "pi", "gemini"}},
			{Name: "disabled-skill", Agents: []string{"pi"}, OffHere: true},
		},
		Projects: []*Project{
			{Dir: proj, Skills: map[string][]string{"release-check": {"claude"}}, Placed: []string{".claude/skills/release-check"}},
		},
		Applied: map[string]*Applied{
			"claude": {Skills: []string{"release-check"}},
			"codex":  {Skills: []string{"release-check"}},
			"agy":    {Skills: []string{"release-check"}},
			"gemini": {Skills: []string{"release-check"}},
			// Simulate an earlier broken sync that already dropped names from Applied.
			"pi": {},
		},
		// Leave SkillsDir empty to also test upgrading from an older library.json
		// that predated SkillsDir tracking.
	}

	// Create agent and project links pointing at the OLD installed library/skills.
	agentLinks := []string{
		filepath.Join(h, ".claude", "skills", "release-check"),
		filepath.Join(h, ".codex", "skills", "release-check"),
		filepath.Join(h, ".gemini", "config", "skills", "release-check"),
		filepath.Join(h, ".gemini", "skills", "release-check"),
		filepath.Join(h, ".pi", "agent", "skills", "release-check"),
	}
	for _, p := range agentLinks {
		if err := os.MkdirAll(filepath.Dir(p), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := dirLink(filepath.Join(oldSkills, "release-check"), p); err != nil {
			t.Skipf("dirLink unsupported here: %v", err)
		}
	}
	staleDisabled := filepath.Join(h, ".pi", "agent", "skills", "disabled-skill")
	if err := dirLink(filepath.Join(oldSkills, "disabled-skill"), staleDisabled); err != nil {
		t.Fatal(err)
	}
	projLink := filepath.Join(proj, ".claude", "skills", "release-check")
	if err := os.MkdirAll(filepath.Dir(projLink), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := dirLink(filepath.Join(oldSkills, "release-check"), projLink); err != nil {
		t.Fatal(err)
	}

	// User-owned real directory and user-owned external symlink must never be deleted.
	userOwnDir := filepath.Join(h, ".pi", "agent", "skills", "user-own")
	write(t, filepath.Join(userOwnDir, "SKILL.md"), "---\nname: user-own\n---\ncustom\n")
	userExtTarget := filepath.Join(h, "my-skills", "ext-skill")
	write(t, filepath.Join(userExtTarget, "SKILL.md"), "---\nname: ext-skill\n---\next\n")
	userExtLink := filepath.Join(h, ".claude", "skills", "ext-skill")
	if err := dirLink(userExtTarget, userExtLink); err != nil {
		t.Fatal(err)
	}
	// Also add a library skill colliding with userExtLink to verify Own: true is preserved for non-moepie links.
	write(t, filepath.Join(oldSkills, "ext-skill", "SKILL.md"), "---\nname: ext-skill\n---\nlib version\n")
	l.Skills = append(l.Skills, &Skill{Name: "ext-skill", Agents: []string{"claude"}})

	// Switch to portable mode beside a synthetic executable, move files over, and
	// DELETE the old installed config folder (as datamove cleanup/dropSources does).
	appDir := filepath.Join(h, "apps", "moepie")
	exe := filepath.Join(appDir, "moepie")
	portData := filepath.Join(appDir, "data")
	write(t, exe, "")
	for _, name := range []string{"release-check", "disabled-skill", "ext-skill"} {
		body, err := os.ReadFile(filepath.Join(oldSkills, name, "SKILL.md"))
		if err != nil {
			t.Fatal(err)
		}
		write(t, filepath.Join(portData, "library", "skills", name, "SKILL.md"), string(body))
	}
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

	// Confirm the links really are dangling before Sync runs.
	if _, err := os.Stat(agentLinks[0]); err == nil {
		t.Fatal("expected agent link to be dangling after old config removal")
	}

	res, err := Sync()
	if err != nil {
		t.Fatalf("Sync: %v", err)
	}

	// Every release-check link (4 agents + project) must now point to portable data/library/skills/release-check.
	wantTarget := filepath.Join(portData, "library", "skills", "release-check")
	for _, p := range append(agentLinks, projLink) {
		// agy is given copies, not links (linkBlind): the dangling link
		// is replaced by magpie's marked copy of the moved skill
		if p == agentLinks[2] {
			if isLink(t, p) || !ours(p, "release-check") {
				t.Fatalf("%s isn't magpie's copy after Sync", p)
			}
			if _, err := os.Stat(filepath.Join(p, "SKILL.md")); err != nil {
				t.Fatalf("%s copy unreadable after Sync: %v", p, err)
			}
			continue
		}
		to, ok := linkAbsTarget(p)
		if !ok {
			t.Fatalf("%s is not a link after Sync", p)
		}
		if !sameLinkPath(to, wantTarget) {
			t.Fatalf("%s points to %q, want %q", p, to, wantTarget)
		}
		if _, err := os.Stat(filepath.Join(p, "SKILL.md")); err != nil {
			t.Fatalf("%s target unreadable after Sync: %v", p, err)
		}
	}

	// The disabled skill's broken symlink must have been cleaned up.
	if _, err := os.Lstat(staleDisabled); !os.IsNotExist(err) {
		t.Fatalf("stale disabled link %s was not removed: %v", staleDisabled, err)
	}

	// User's own folder and user's own external link must stay untouched, and
	// ext-skill collision must still be reported as Own: true.
	if _, err := os.Stat(filepath.Join(userOwnDir, "SKILL.md")); err != nil {
		t.Fatalf("user-own dir damaged: %v", err)
	}
	if to, ok := linkAbsTarget(userExtLink); !ok || !sameLinkPath(to, userExtTarget) {
		t.Fatalf("user external link modified: %q, ok=%v", to, ok)
	}
	hasExtOwn := false
	for _, pr := range res.Problems {
		if pr.What == "skill:release-check" || pr.What == "project:release-check" {
			t.Fatalf("unexpected problem for migrated skill: %+v", pr)
		}
		if pr.Agent == "claude" && pr.What == "skill:ext-skill" && pr.Own {
			hasExtOwn = true
		}
	}
	if !hasExtOwn {
		t.Fatalf("expected Own conflict for user's external ext-skill link; got problems %+v", res.Problems)
	}

	// Library must now record the new SkillsDir.
	saved, err := load()
	if err != nil {
		t.Fatal(err)
	}
	if !sameLinkPath(saved.SkillsDir, filepath.Join(portData, "library", "skills")) {
		t.Fatalf("saved SkillsDir = %q, want %q", saved.SkillsDir, filepath.Join(portData, "library", "skills"))
	}

	// Second move: relocate the portable folder to a completely arbitrary path
	// (only recognizable through SkillsDir / PrevSkillsDirs!) and verify
	// RelinkMovedSkills(false) repairs links immediately without full Sync.
	appDir2 := filepath.Join(h, "moved-elsewhere", "moepie")
	exe2 := filepath.Join(appDir2, "moepie")
	portData2 := filepath.Join(appDir2, "data")
	write(t, exe2, "")
	write(t, filepath.Join(portData2, "library", "skills", "release-check", "SKILL.md"), "---\nname: release-check\ndescription: check\n---\nbody\n")
	rawLib, err := os.ReadFile(filepath.Join(portData, "library.json"))
	if err != nil {
		t.Fatal(err)
	}
	write(t, filepath.Join(portData2, "library.json"), string(rawLib))
	if err := os.RemoveAll(portData); err != nil {
		t.Fatal(err)
	}
	appdir.UseExecutable(exe2)
	prevSkillsExe = func() (string, error) { return exe2, nil }

	RelinkMovedSkills(false)

	wantTarget2 := filepath.Join(portData2, "library", "skills", "release-check")
	for _, p := range append(agentLinks, projLink) {
		if p == agentLinks[2] { // agy's copy (linkBlind), as above
			if isLink(t, p) || !ours(p, "release-check") {
				t.Fatalf("%s isn't magpie's copy after the second move", p)
			}
			continue
		}
		to, ok := linkAbsTarget(p)
		if !ok || !sameLinkPath(to, wantTarget2) {
			t.Fatalf("after second move %s -> %q (ok=%v), want %q", p, to, ok, wantTarget2)
		}
	}
	saved2, err := load()
	if err != nil {
		t.Fatal(err)
	}
	if !sameLinkPath(saved2.SkillsDir, filepath.Join(portData2, "library", "skills")) {
		t.Fatalf("saved2 SkillsDir = %q", saved2.SkillsDir)
	}
	if !slices.ContainsFunc(saved2.PrevSkillsDirs, func(d string) bool { return sameLinkPath(d, filepath.Join(portData, "library", "skills")) }) {
		t.Fatalf("expected previous portable dir in PrevSkillsDirs, got %v", saved2.PrevSkillsDirs)
	}
}

// Legacy ~/.config/magpie → ~/.config/moepie migration leaves external agent
// and project symlinks pointing at ~/.config/magpie/library/skills/* even while
// the old folder remains on disk. RelinkMovedSkills(true) must re-point them
// cleanly to ~/.config/moepie/library/skills/* without touching unrelated files.
func TestRelinkMovedSkillsAfterLegacyMagpieMigration(t *testing.T) {
	h := sandbox(t)
	write(t, filepath.Join(h, ".claude", "settings.json"), "{}")
	proj := filepath.Join(h, "proj")
	if err := os.MkdirAll(proj, 0o755); err != nil {
		t.Fatal(err)
	}

	cfgRoot := filepath.Dir(appdir.Config())
	legacySkills := filepath.Join(cfgRoot, "magpie", "library", "skills")
	newSkills := filepath.Join(appdir.Config(), "library", "skills")
	write(t, filepath.Join(legacySkills, "pdf", "SKILL.md"), "---\nname: pdf\n---\nbody\n")
	write(t, filepath.Join(newSkills, "pdf", "SKILL.md"), "---\nname: pdf\n---\nbody\n")

	l := &Library{
		Skills:   []*Skill{{Name: "pdf", Agents: []string{"claude"}}},
		Projects: []*Project{{Dir: proj, Skills: map[string][]string{"pdf": {"claude"}}, Placed: []string{".claude/skills/pdf"}}},
		Applied:  map[string]*Applied{"claude": {Skills: []string{"pdf"}}},
	}
	if err := l.save(); err != nil {
		t.Fatal(err)
	}

	claudeLink := filepath.Join(h, ".claude", "skills", "pdf")
	projLink := filepath.Join(proj, ".claude", "skills", "pdf")
	for _, p := range []string{claudeLink, projLink} {
		if err := os.MkdirAll(filepath.Dir(p), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := dirLink(filepath.Join(legacySkills, "pdf"), p); err != nil {
			t.Skipf("dirLink unsupported here: %v", err)
		}
	}

	RelinkMovedSkills(true)

	want := filepath.Join(newSkills, "pdf")
	for _, p := range []string{claudeLink, projLink} {
		to, ok := linkAbsTarget(p)
		if !ok || !sameLinkPath(to, want) {
			t.Fatalf("%s -> %q (ok=%v), want %q", p, to, ok, want)
		}
	}

	// Ensure no backup clutter was created by relinking our own migrated links.
	if es, err := os.ReadDir(BackupDir()); err == nil && len(es) > 0 {
		t.Fatalf("unexpected backups created during relink: %v", es)
	}

	// Verify SkillsDir is recorded in library.json and does not leak into Collect().
	b, err := Collect()
	if err != nil || b == nil || len(b.Skills) != 1 || !strings.EqualFold(b.Skills[0].Name, "pdf") {
		t.Fatalf("unexpected collected bundle: %+v, %v", b, err)
	}
}
