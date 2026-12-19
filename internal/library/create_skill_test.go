package library

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func TestCreateSkillWritesAndSyncs(t *testing.T) {
	h := sandbox(t)

	md := "---\nname: release-checklist\ndescription: Standard release verification steps\n---\n\n# Release Checklist\n\n1. Run tests.\n"
	res, err := CreateSkill("release-checklist", md, []string{"claude"})
	if err != nil {
		t.Fatalf("CreateSkill: %v", err)
	}
	if res == nil {
		t.Fatal("expected non-nil Result")
	}

	got, err := SkillText("release-checklist")
	if err != nil {
		t.Fatalf("SkillText: %v", err)
	}
	if !strings.Contains(got, "Release Checklist") {
		t.Fatalf("unexpected SKILL.md content: %q", got)
	}

	// Verify synced into claude skills dir.
	if _, err := os.Stat(filepath.Join(h, ".claude", "skills", "release-checklist", "SKILL.md")); err != nil {
		t.Fatalf("expected skill synced to claude: %v", err)
	}

	// Duplicate name (exact and case-insensitive) must fail.
	if _, err := CreateSkill("release-checklist", md, []string{"claude"}); err == nil {
		t.Fatal("expected duplicate CreateSkill to fail")
	}
	if _, err := CreateSkill("Release-Checklist", md, []string{"claude"}); err == nil {
		t.Fatal("expected case-insensitive duplicate CreateSkill to fail")
	}

	// Untracked existing directory on disk must not be overwritten.
	untrackedDir := SkillPath("untracked-skill")
	if err := os.MkdirAll(untrackedDir, 0o700); err != nil {
		t.Fatal(err)
	}
	sentinel := filepath.Join(untrackedDir, "SKILL.md")
	if err := os.WriteFile(sentinel, []byte("original user content"), 0o600); err != nil {
		t.Fatal(err)
	}
	if _, err := CreateSkill("untracked-skill", md, []string{"claude"}); err == nil {
		t.Fatal("expected untracked existing directory to be rejected")
	}
	if b, err := os.ReadFile(sentinel); err != nil || string(b) != "original user content" {
		t.Fatalf("untracked directory content was modified: %q err=%v", string(b), err)
	}

	// Windows reserved device names must be rejected (case-insensitive).
	for _, reserved := range []string{"CON", "con", "NUL", "PRN", "AUX", "COM1", "lpt9"} {
		if _, err := CreateSkill(reserved, md, []string{"claude"}); err == nil {
			t.Fatalf("expected Windows reserved name %q to fail", reserved)
		}
	}

	// Invalid and unknown agent IDs must be rejected without creating files on disk.
	for _, badAgent := range []string{"../evil", "unknown-agent"} {
		if _, err := CreateSkill("agent-check", md, []string{badAgent}); err == nil {
			t.Fatalf("expected invalid agent %q to fail", badAgent)
		}
		if _, err := os.Lstat(SkillPath("agent-check")); !os.IsNotExist(err) {
			t.Fatalf("expected no skill dir left behind for rejected agent %q, err=%v", badAgent, err)
		}
	}

	// Invalid name or empty markdown must fail.
	if _, err := CreateSkill("../escape", md, []string{"claude"}); err == nil {
		t.Fatal("expected invalid skill name to fail")
	}
	if _, err := CreateSkill("empty-skill", "   ", []string{"claude"}); err == nil {
		t.Fatal("expected empty markdown to fail")
	}
}
