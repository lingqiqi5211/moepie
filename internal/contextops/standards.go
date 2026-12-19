package contextops

import (
	"errors"
	"fmt"
	"slices"
	"strings"
	"time"
)

// Standards only rank cases for a human to inspect. They can never change
// feedback, pass an acceptance check, or write instructions for an agent.
type Standard struct {
	Version string   `json:"version"`
	Cues    []string `json:"cues"`
}

func baseline() Standard {
	return Standard{DefaultStandard, []string{"intent", "ignored", "quality", "missing"}}
}
func (s Standard) flags(t *ReviewTask) bool {
	for _, g := range t.Goals {
		if g.Signal != "" && slices.Contains(s.Cues, g.Signal) {
			return true
		}
	}
	return false
}

type TrialScore struct {
	FalseAlarms int `json:"falseAlarms"`
	Missed      int `json:"missed"`
	Alerts      int `json:"alerts"`
}

type TrialCase struct {
	ID       string `json:"taskID"`
	Revision int    `json:"revision"`
	Label    string `json:"label"`
	Previous bool   `json:"previous"`
	Proposed bool   `json:"proposed"`
}

type StandardChange struct {
	Scope     string      `json:"scope"`
	Previous  Standard    `json:"previous"`
	Proposed  Standard    `json:"proposed"`
	Cue       string      `json:"cue"`
	Enable    bool        `json:"enable"`
	Train     []TrialCase `json:"train"`
	Test      []TrialCase `json:"test"`
	Before    TrialScore  `json:"before"`
	After     TrialScore  `json:"after"`
	Eligible  bool        `json:"eligible"`
	At        int64       `json:"at"`
	Reverted  bool        `json:"reverted,omitempty"`
	CanRevert bool        `json:"canRevert,omitempty"`
}

func (b *ReviewBook) standard(scope string) Standard {
	for i := len(b.Standards) - 1; i >= 0; i-- {
		if s := b.Standards[i]; s.Scope == scope {
			return s.Proposed
		}
	}
	return baseline()
}

func (b *ReviewBook) Current(t *ReviewTask) TaskJudgment {
	s := b.standard(t.Scope())
	return TaskJudgment{Revision: t.Revision, State: t.verdict(s), Standard: s.Version}
}

func (s *TrialScore) add(label string, alert bool) {
	if alert {
		s.Alerts++
		if label != "miss" {
			s.FalseAlarms++
		}
	} else if label == "miss" {
		s.Missed++
	}
}

// TrialSources is a fresh, bounded view of readable sessions. Keep recorded
// judgments when a source disappears, but stop training on them.
type TrialSource struct {
	Project  string
	Modified int64
}
type TrialSources map[string]TrialSource

func (b *ReviewBook) canLearn(t *ReviewTask, sources TrialSources) bool {
	for _, g := range t.Goals {
		s, ok := sources[g.Ref]
		c := b.Cursors[g.Ref]
		if !ok || !c.Done || s.Project != t.Project || s.Modified != c.Modified {
			return false
		}
	}
	return true
}

// Group copies before splitting. A continued task is a single case. Reserve
// the newer half before selecting one cue from the older examples. Compare
// raw alerts, never the verdict after applying the user's label.
func (b *ReviewBook) Trial(t *ReviewTask, sources TrialSources) StandardChange {
	scope := t.Scope()
	old := b.standard(scope)
	trial := StandardChange{Scope: scope, Previous: old, Proposed: old}
	if scope == "" {
		return trial
	}
	for i := len(b.Standards) - 1; i >= 0; i-- {
		if s := b.Standards[i]; s.Scope == scope {
			trial.CanRevert = !s.Reverted
			break
		}
	}
	var rows []*ReviewTask
	for _, r := range b.Tasks {
		if r.Scope() != scope || r.Field("experience") == "" || r.Goals[0].Reply == nil || !b.canLearn(r, sources) {
			continue
		}
		rows = append(rows, r)
	}
	slices.SortFunc(rows, byReviewTime)
	used, sessions := map[string]bool{}, map[string]bool{}
	examples := rows[:0]
	for _, r := range rows {
		key := r.Goals[0].Fingerprint
		duplicate := key == "" || used[key]
		used[key] = true
		for _, g := range r.Goals {
			duplicate = duplicate || sessions[g.Ref]
		}
		for _, g := range r.Goals {
			sessions[g.Ref] = true
		}
		if duplicate {
			continue
		}
		examples = append(examples, r)
	}
	mid := len(examples) / 2
	best := 0
	for _, cue := range []string{"addition", "retry", "missing", "quality", "intent", "ignored"} {
		next := Standard{Cues: slices.Clone(old.Cues)}
		enable := !slices.Contains(old.Cues, cue)
		if enable {
			next.Cues = append(next.Cues, cue)
		} else {
			next.Cues = slices.DeleteFunc(next.Cues, func(v string) bool { return v == cue })
		}
		gain := 0
		for _, r := range examples[:mid] {
			if old.flags(r) == next.flags(r) {
				continue
			}
			if next.flags(r) == (r.Field("experience") == "miss") {
				gain++
			} else {
				gain--
			}
		}
		if gain > best {
			trial.Cue, trial.Enable, trial.Proposed, best = cue, enable, next, gain
		}
	}
	var positive, negative, lost bool
	for i, r := range examples {
		c := TrialCase{r.ID, r.Revision, r.Field("experience"), old.flags(r), trial.Proposed.flags(r)}
		if i < mid {
			trial.Train = append(trial.Train, c)
			continue
		}
		trial.Test = append(trial.Test, c)
		trial.Before.add(c.Label, c.Previous)
		trial.After.add(c.Label, c.Proposed)
		if c.Label == "miss" {
			positive = true
			lost = lost || c.Previous && !c.Proposed
		} else {
			negative = true
		}
		if c.Previous && !c.Proposed && (r.Field("acceptance") == "failed" || r.Field("outcome") == "takeover") {
			lost = true
		}
	}
	if trial.Cue != "" {
		trial.Proposed.Version = digest(fmt.Sprint(scope, old.Version, trial.Cue, trial.Train, trial.Test, len(b.Standards)))[:12]
		trial.Eligible = mid >= 2 && positive && negative && !lost && trial.After.Missed <= trial.Before.Missed && trial.After.FalseAlarms <= trial.Before.FalseAlarms && trial.After.Missed+trial.After.FalseAlarms < trial.Before.Missed+trial.Before.FalseAlarms
	}
	return trial
}

func (b *ReviewBook) SetStandard(id, version string, rollback bool, now time.Time, sources TrialSources) error {
	t := b.Tasks[id]
	if t == nil {
		return errors.New("task no longer exists")
	}
	trial := b.Trial(t, sources)
	if rollback {
		if trial.Previous.Version != version {
			return errors.New("standard changed")
		}
		found := false
		for i := len(b.Standards) - 1; i >= 0; i-- {
			s := b.Standards[i]
			if s.Scope == trial.Scope {
				if !s.Reverted {
					trial = StandardChange{Scope: s.Scope, Previous: s.Proposed, Proposed: s.Previous, Reverted: true}
					found = true
				}
				break
			}
		}
		if !found {
			return errors.New("nothing to roll back")
		}
	} else if !trial.Eligible || trial.Proposed.Version != version {
		return errors.New("insufficient independent evidence or trial changed")
	}
	trial.At = now.Unix()
	b.Standards = append(b.Standards, trial)
	return nil
}

func byReviewTime(a, b *ReviewTask) int {
	if a.EndedAt < b.EndedAt {
		return -1
	}
	if a.EndedAt > b.EndedAt {
		return 1
	}
	return strings.Compare(a.ID, b.ID)
}

func (b *ReviewBook) Complete(t *ReviewTask) bool {
	for _, g := range t.Goals {
		if !b.Cursors[g.Ref].Done {
			return false
		}
	}
	return true
}

type ReviewCounts struct {
	Total       int            `json:"total"`
	States      map[string]int `json:"states"`
	Miss        int            `json:"miss"`
	Rated       int            `json:"rated"`
	Failed      int            `json:"failed"`
	Corrections int            `json:"corrections"`
	Takeovers   int            `json:"takeovers"`
}

type ReviewSnapshot struct {
	At        int64          `json:"at"`
	Project   string         `json:"project"`
	Counts    ReviewCounts   `json:"counts"`
	Revisions map[string]int `json:"revisions"`
}

func (b *ReviewBook) Summary(project, agent string, since time.Time) (ReviewSnapshot, []*ReviewTask) {
	report := ReviewSnapshot{Project: project, Counts: ReviewCounts{States: map[string]int{}}, Revisions: map[string]int{}}
	var tasks []*ReviewTask
	for _, t := range b.Tasks {
		if project != "" && t.Project != project || !t.HasAgent(agent) || t.EndedAt < since.Unix() || !b.Complete(t) {
			continue
		}
		tasks = append(tasks, t)
		report.Revisions[t.ID] = t.Revision
		c := &report.Counts
		c.Total++
		c.Corrections += t.Corrections()
		if t.Field("outcome") == "takeover" {
			c.Takeovers++
		}
		c.States[b.Current(t).State]++
		if v := t.Field("experience"); v != "" {
			c.Rated++
			if v == "miss" {
				c.Miss++
			}
		}
		if t.Field("acceptance") == "failed" {
			c.Failed++
		}
	}
	slices.SortFunc(tasks, func(a, z *ReviewTask) int { return byReviewTime(z, a) })
	return report, tasks
}

func (b *ReviewBook) Finish(run ReviewRun, project string) {
	b.Runs = append(b.Runs, run)
	b.Runs = b.Runs[max(0, len(b.Runs)-50):]
	if run.Pending+run.Failed > 0 {
		return
	}
	for i := len(b.Reports) - 1; i >= 0; i-- {
		s := b.Reports[i]
		if s.Project == project && run.At-s.At < 7*86400 {
			return
		}
	}
	report, _ := b.Summary(project, "", time.Unix(run.At, 0).AddDate(0, 0, -7))
	report.At = run.At
	b.Reports = append(b.Reports, report)
	b.Reports = b.Reports[max(0, len(b.Reports)-26):]
}
