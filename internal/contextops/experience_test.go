package contextops

import (
	"bytes"
	"fmt"
	"os"
	"testing"
	"time"

	"github.com/yetone/magpie/internal/sessions"
)

func reviewParts(ask, answer string) []sessions.Part {
	return []sessions.Part{{Role: "user", Kind: "text", Text: ask}, {Role: "assistant", Kind: "text", Model: "model-a", Text: answer}}
}

func TestReviewResumeFeedbackAndSnapshot(t *testing.T) {
	isolateDirs(t)
	now := time.Now().Truncate(time.Second)
	s := sessions.Session{Agent: "pi", ID: "original", Last: now.Add(-time.Hour)}
	ref := sessions.SessionRef(s)
	turns := append(reviewParts("排查导入超时", "unpublished answer"), reviewParts("我说过先查原任务", "ok")...)
	turns = append(turns, reviewParts("还是不对", "done")...)
	err := UpdateReviewBook(func(b *ReviewBook) error {
		if err := b.Ingest(s, "project", sessions.Transcript{Parts: turns[:2], Cut: true}, ReviewCursor{}, now); err != nil {
			return err
		}
		if snap, _ := b.Summary("", "", time.Time{}); snap.Counts.Total != 0 {
			t.Fatal("incomplete source counted")
		}
		return nil
	})
	if err != nil {
		t.Fatal(err)
	}
	data, err := os.ReadFile(reviewFile())
	if err != nil || bytes.Contains(data, []byte("unpublished answer")) {
		t.Fatalf("review retained raw text: %v", err)
	}
	b, err := ReadReviewBook()
	if err != nil {
		t.Fatal(err)
	}
	before := b.Cursors[ref]
	if err := b.Ingest(s, "project", sessions.Transcript{From: 1, Parts: turns[2:]}, before, now); err == nil {
		t.Fatal("accepted a changed checkpoint")
	}
	if err := b.Ingest(s, "project", sessions.Transcript{From: 1, Parts: turns[1:]}, before, now); err != nil {
		t.Fatal(err)
	}
	if err := b.Ingest(s, "project", sessions.Transcript{}, b.Cursors[ref], now); err != nil {
		t.Fatal(err)
	}
	snap, rows := b.Summary("project", "pi", time.Time{})
	if len(rows) != 1 || len(rows[0].Goals) != 3 || snap.Counts.States["pending"] != 1 || snap.Counts.Miss != 0 {
		t.Fatalf("corrections inflated counts: %+v", snap)
	}
	task := rows[0]
	edit := func(field, value string) {
		t.Helper()
		if err := b.Edit(ReviewEdit{TaskID: task.ID, Revision: task.Revision, Field: field, Value: value}, now); err != nil {
			t.Fatal(err)
		}
	}
	edit("correction", "1")
	edit("correction", "2")
	snap, _ = b.Summary("project", "pi", time.Time{})
	if snap.Counts.Corrections != 2 || snap.Counts.Total != 1 || snap.Counts.Miss != 0 {
		t.Fatal("turn corrections counted as task ratings")
	}
	edit("uncorrect", "1")
	edit("experience", "miss")
	edit("acceptance", "passed")
	edit("outcome", "recovered")
	b.Finish(ReviewRun{At: now.Unix()}, "project")
	edit("experience", "changed")
	if b.Current(task).State != "excluded" || len(b.Reports) != 1 || b.Reports[0].Counts.Miss != 1 || b.Reports[0].Revisions[task.ID] == task.Revision {
		t.Fatal("correction rewrote the previous report")
	}
	edit("acceptance", "failed")
	edit("experience", "")
	snap, _ = b.Summary("", "", time.Time{})
	if snap.Counts.Failed != 1 || snap.Counts.Rated != 0 || snap.Counts.Miss != 0 || snap.Counts.States["confirmed"] != 1 {
		t.Fatalf("acceptance became a user rating: %+v", snap)
	}
	edit("acceptance", "")
	if b.Current(task).State != "pending" {
		t.Fatal("withdrawn feedback still active")
	}
	edit("split", "1")
	other := b.Tasks[b.Cursors[ref].TaskID]
	if other == task || other.Goals[0].Signal != "" || len(task.Goals) != 1 || other.Corrections() != 1 || task.Corrections() != 0 {
		t.Fatal("split left a correction on the new goal")
	}
	e := ReviewEdit{TaskID: task.ID, Revision: task.Revision, Field: "merge", Value: other.ID, OtherRevision: other.Revision}
	other.Project = "elsewhere"
	if err := b.Edit(e, now); err == nil {
		t.Fatal("merged unrelated projects")
	}
	other.Project = "project"
	if err := b.Edit(e, now); err != nil {
		t.Fatal(err)
	}
	if len(b.Tasks) != 1 || b.Cursors[ref].TaskID != task.ID || len(task.Goals) != 3 || !task.Includes(other.ID) || task.Corrections() != 1 {
		t.Fatal("continuation lost")
	}
	if b.ResolveTask(other.ID) != task || b.ResolveTask("missing") != nil {
		t.Fatal("continuation changed its identity")
	}
	if err := b.Edit(e, now); err == nil {
		t.Fatal("stale write")
	}
}

func TestStandardRequiresIndependentExamples(t *testing.T) {
	isolateDirs(t)
	b, err := ReadReviewBook()
	if err != nil {
		t.Fatal(err)
	}
	now := time.Now()
	live := TrialSources{}
	var rows []*ReviewTask
	for i := 0; i < 6; i++ {
		s := sessions.Session{Agent: "pi", ID: fmt.Sprint(i), Last: now.Add(time.Duration(i-10) * time.Hour)}
		label, cue := "miss", "我说过先复查"
		if i%2 == 1 {
			label, cue = "changed", "还缺一个新增项目"
		}
		parts := append(reviewParts(fmt.Sprintf("排查问题%d", i), "reply"), reviewParts(cue, "ok")...)
		if i == 4 {
			parts[1].Model = "new-model"
		}
		if i == 5 {
			parts[0].Text = parts[0].Text[:len(parts[0].Text)-1] + "3"
		}
		if err := b.Ingest(s, "project", sessions.Transcript{Parts: parts}, ReviewCursor{}, now); err != nil {
			t.Fatal(err)
		}
		r := b.Tasks[b.Cursors[sessions.SessionRef(s)].TaskID]
		rows = append(rows, r)
		live[sessions.SessionRef(s)] = TrialSource{"project", s.Last.UnixNano()}
		if err := b.Edit(ReviewEdit{TaskID: r.ID, Revision: r.Revision, Field: "experience", Value: label}, now); err != nil {
			t.Fatal(err)
		}
		if i == 2 && b.Trial(r, live).Eligible {
			t.Fatal("promoted a rule without independent controls")
		}
	}
	first := rows[0]
	trial := b.Trial(first, live)
	if !trial.Eligible || trial.Cue != "missing" || trial.Enable || len(trial.Train) != 2 || len(trial.Test) != 2 || trial.After.FalseAlarms != 0 || trial.Before.FalseAlarms != 1 {
		t.Fatalf("unexpected trial: %+v", trial)
	}
	unavailable := rows[0].Goals[0].Ref
	saved := live[unavailable]
	delete(live, unavailable)
	if b.Trial(first, live).Eligible || b.SetStandard(first.ID, trial.Proposed.Version, false, now, live) == nil {
		t.Fatal("trial reused an unavailable source")
	}
	live[unavailable] = saved
	if err := b.Edit(ReviewEdit{TaskID: first.ID, Revision: first.Revision, Field: "experience", Value: ""}, now); err != nil {
		t.Fatal(err)
	}
	if b.Trial(first, live).Eligible || b.SetStandard(first.ID, trial.Proposed.Version, false, now, live) == nil {
		t.Fatal("withdrawn rating used as training evidence")
	}
	if err := b.Edit(ReviewEdit{TaskID: first.ID, Revision: first.Revision, Field: "experience", Value: "miss"}, now); err != nil {
		t.Fatal(err)
	}
	if b.SetStandard(first.ID, trial.Proposed.Version, false, now, live) == nil {
		t.Fatal("stale trial accepted after relabeling")
	}
	trial = b.Trial(first, live)
	if err := b.SetStandard(first.ID, trial.Proposed.Version, false, now, live); err != nil {
		t.Fatal(err)
	}
	if b.Current(rows[4]).Standard != DefaultStandard || b.Current(first).Standard == DefaultStandard || first.Judgments[0].Standard != DefaultStandard {
		t.Fatal("model or history contaminated")
	}
	if err := b.SetStandard(first.ID, trial.Proposed.Version, true, now, nil); err != nil {
		t.Fatal(err)
	}
	if b.Current(first).Standard != DefaultStandard || b.Trial(first, live).CanRevert {
		t.Fatal("rollback failed")
	}
	last := rows[3]
	if err := b.Edit(ReviewEdit{TaskID: last.ID, Revision: last.Revision, Field: "outcome", Value: "takeover"}, now); err != nil {
		t.Fatal(err)
	}
	if b.Trial(first, live).Eligible {
		t.Fatal("suppressed a hand-off")
	}
}
