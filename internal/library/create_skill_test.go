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

	// Duplicate name must fail.
	if _, err := CreateSkill("release-checklist", md, []string{"claude"}); err == nil {
		t.Fatal("expected duplicate CreateSkill to fail")
	}

	// Invalid name or empty markdown must fail.
	if _, err := CreateSkill("../escape", md, []string{"claude"}); err == nil {
		t.Fatal("expected invalid skill name to fail")
	}
	if _, err := CreateSkill("empty-skill", "   ", []string{"claude"}); err == nil {
		t.Fatal("expected empty markdown to fail")
	}
}
