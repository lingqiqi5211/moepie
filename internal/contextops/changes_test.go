package contextops

import (
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/yetone/magpie/internal/library"
	"github.com/yetone/magpie/internal/settings"
)

func TestProjectSkillPreviewApplyAndUndo(t *testing.T) {
	isolateDirs(t)
	home := t.TempDir()
	t.Setenv("XDG_CONFIG_HOME", home)
	if !strings.HasPrefix(settings.Dir(), home+string(os.PathSeparator)) {
		t.Fatal("test needs an isolated config directory")
	}
	proj, err := filepath.EvalSymlinks(home)
	if err != nil {
		t.Fatal(err)
	}
	catalog, _ := json.Marshal(map[string]any{"projects": []map[string]string{{"dir": proj}}})
	if err := os.MkdirAll(settings.Dir(), 0700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(settings.Dir(), "library.json"), catalog, 0600); err != nil {
		t.Fatal(err)
	}
	dir := filepath.Join(proj, library.ProjectSkillsDir("pi"), "debug")
	if err := os.MkdirAll(dir, 0700); err != nil {
		t.Fatal(err)
	}
	file := filepath.Join(dir, "SKILL.md")
	original := "---\r\nname: debug\r\n---\r\nRead all logs.\r\n"
	write := func(text string) {
		t.Helper()
		if err := os.WriteFile(file, []byte(text), 0600); err != nil {
			t.Fatal(err)
		}
	}
	check := func(text string) {
		t.Helper()
		got, err := os.ReadFile(file)
		if err != nil || string(got) != text {
			t.Fatalf("%s %v", got, err)
		}
	}
	write(original)
	in := ChangeProposal{Task: ChangeTask{TaskID: "source", Agent: "pi", Project: proj, Kind: "debug", Model: "one", EndedAt: time.Now().Unix() - 120}, Mode: "skill", Skill: "debug", Before: "Read all logs.", After: "Start with the failing lines.", Evidence: "pi:session/1"}
	preview, err := PreviewChange(in)
	if err != nil {
		t.Fatal(err)
	}
	check(original)
	write(original + "extra")
	if _, err := ApplyChange(preview.ID); !errors.Is(err, ErrChangeDrift) {
		t.Fatalf("stale preview accepted: %v", err)
	}
	check(original + "extra")
	write(original)
	applied, err := ApplyChange(preview.ID)
	if err != nil {
		t.Fatal(err)
	}
	changed := strings.Replace(original, in.Before, in.After, 1)
	check(changed)
	if applied.Verification.Status != "pending" || applied.FileState != "current" {
		t.Fatalf("writing is not verification: %+v", applied)
	}
	write(changed + "later")
	if _, err := UndoChange(preview.ID); !errors.Is(err, ErrChangeDrift) {
		t.Fatalf("stale undo accepted: %v", err)
	}
	check(changed + "later")
	write(changed)
	if _, err := UndoChange(preview.ID); err != nil {
		t.Fatal(err)
	}
	check(original)
	in.Skill = "../debug"
	if _, err := PreviewChange(in); err == nil {
		t.Fatal("accepted non-local skill")
	}
}

func TestSkillVerificationNeedsMatchedLaterTasks(t *testing.T) {
	rec := ChangeRecord{ChangeProposal: ChangeProposal{Task: ChangeTask{TaskID: "src", Project: "/proj", Agent: "pi", Model: "m", Kind: "debug"}}, AppliedAt: 101, ApplyStarted: 100, BeforeVersion: "old", AfterVersion: "new"}
	zero, one, ok := 0, 1, true
	old := ChangeSample{Project: "/proj", Agent: "pi", Model: "m", Kind: "debug", SkillVersion: "old", StartedAt: 5, EndedAt: 50, Corrections: &one, Completed: &ok}
	next := old
	next.StartedAt = 120
	next.EndedAt = 130
	next.SkillVersion = "new"
	next.Corrections = &zero
	other := next
	other.Model = "m2"
	unseen := next
	unseen.SkillVersion = ""
	rec.Samples = []ChangeSample{old, old, other, unseen}
	if v := compareChangeSamples(rec); v.Status != "incomparable" || v.Different != 1 || v.Unverified != 1 {
		t.Fatalf("%+v", v)
	}
	rec.Samples = append(rec.Samples, next, next)
	if v := compareChangeSamples(rec); v.Status != "improved" {
		t.Fatalf("%+v", v)
	}
	failed := false
	rec.Samples[4].Completed = &failed
	if v := compareChangeSamples(rec); v.Status != "regressed" {
		t.Fatalf("%+v", v)
	}
}
