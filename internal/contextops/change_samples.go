package contextops

import (
	"encoding/hex"
	"errors"
	"slices"
	"strings"
)

const maxChangeSamples = 100

// ChangeSample refers to one finished task and the observed skill version it
// used. Absent metrics and versions stay unknown. Times use Unix seconds.
type ChangeSample struct {
	TaskID       string `json:"taskID"`
	Project      string `json:"project"`
	Agent        string `json:"agent"`
	Model        string `json:"model"`
	Kind         string `json:"kind"`
	StartedAt    int64  `json:"startedAt"`
	EndedAt      int64  `json:"endedAt"`
	SkillVersion string `json:"skillVersion,omitempty"`
	Corrections  *int   `json:"corrections,omitempty"`
	Completed    *bool  `json:"completed,omitempty"`
	EvidenceRef  string `json:"evidenceRef"`
}

type ChangePeriod struct {
	Tasks                int   `json:"tasks"`
	Start                int64 `json:"start,omitempty"`
	End                  int64 `json:"end,omitempty"`
	Corrections          int   `json:"corrections"`
	TasksWithCorrections int   `json:"tasksWithCorrections"`
	Completed            int   `json:"completed"`
	TasksWithOutcome     int   `json:"tasksWithOutcome"`
}

// ChangeVerification reports evidence of later use and observed outcomes.
// An observed improvement does not attribute causality to the edit.
type ChangeVerification struct {
	Status     string       `json:"status"` // pending | manual_pending | incomparable | improved | unchanged | regressed
	Before     ChangePeriod `json:"before"`
	After      ChangePeriod `json:"after"`
	Different  int          `json:"different"`
	Unverified int          `json:"unverified"`
}

// SampleCandidates only suggests observations for confirmation. Use the whole
// source interval conservatively. A file on disk today cannot tell us which
// version ran, and silence gives no count of corrections or proof of success.
func (b *ReviewBook) SampleCandidates(task *ReviewTask, live TrialSources) []ChangeSample {
	scope := task.Scope()
	if scope == "" {
		return nil
	}
	var rows []*ReviewTask
	for _, t := range b.Tasks {
		if t.Scope() == scope && b.canLearn(t, live) {
			rows = append(rows, t)
		}
	}
	slices.SortFunc(rows, func(a, z *ReviewTask) int { return byReviewTime(z, a) })
	var out []ChangeSample
	for _, t := range rows {
		first := t.Goals[0]
		start := first.SessionStart
		for _, g := range t.Goals {
			start = min(start, g.SessionStart)
		}
		if start <= 0 || start > t.EndedAt || first.Reply == nil {
			continue
		}
		agent, _, _ := strings.Cut(first.Ref, ":")
		s := ChangeSample{TaskID: t.ID, Project: t.Project, Agent: agent, Model: first.Model, Kind: t.Kind,
			StartedAt: start, EndedAt: t.EndedAt, EvidenceRef: first.Ref}
		if n := t.Corrections(); n > 0 {
			s.Corrections = &n
		}
		if v := t.Field("acceptance"); v != "" {
			passed := v == "passed"
			s.Completed = &passed
		}
		out = append(out, s)
		if len(out) >= maxChangeSamples {
			break
		}
	}
	return out
}

// RecordChangeSample registers or corrects one observation per task on a
// change. A sample can remain recorded without being comparable.
func RecordChangeSample(id string, sample ChangeSample) (ChangeView, error) {
	task := ChangeTask{TaskID: sample.TaskID, Project: sample.Project, Agent: sample.Agent, Model: sample.Model, Kind: sample.Kind, EndedAt: sample.EndedAt}
	if err := task.normalize(); err != nil {
		return ChangeView{}, err
	}
	sample.TaskID, sample.Project, sample.Agent, sample.Model, sample.Kind = task.TaskID, task.Project, task.Agent, task.Model, task.Kind
	sample.EvidenceRef = strings.TrimSpace(sample.EvidenceRef)
	sample.SkillVersion = strings.ToLower(strings.TrimSpace(sample.SkillVersion))
	if sample.StartedAt <= 0 || sample.EndedAt < sample.StartedAt || sample.EvidenceRef == "" || len(sample.EvidenceRef) > 2000 {
		return ChangeView{}, errors.New("enter a completed sample's time range and evidence reference")
	}
	if sample.SkillVersion != "" {
		if _, err := hex.DecodeString(sample.SkillVersion); err != nil || len(sample.SkillVersion) != 64 {
			return ChangeView{}, errors.New("skill version must be a SHA-256 digest")
		}
	}
	if sample.Corrections != nil && (*sample.Corrections < 0 || *sample.Corrections > 10000) {
		return ChangeView{}, errors.New("enter between 0 and 10000 corrections, or leave the count unknown")
	}
	unlock, err := lockChanges()
	if err != nil {
		return ChangeView{}, err
	}
	defer unlock()
	records, err := loadChanges()
	if err != nil {
		return ChangeView{}, err
	}
	rec, err := findChange(records, id)
	if err != nil {
		return ChangeView{}, err
	}
	if rec.Status != "applied" && rec.Status != "undone" {
		return ChangeView{}, errors.New("verification samples require an applied skill change")
	}
	for i := range rec.Samples {
		if rec.Samples[i].TaskID == sample.TaskID {
			rec.Samples[i] = sample
			if err := saveChanges(records); err != nil {
				return ChangeView{}, err
			}
			return changeView(*rec, true), nil
		}
	}
	if len(rec.Samples) >= maxChangeSamples {
		return ChangeView{}, errors.New("this change already has 100 samples; an existing task observation can be corrected")
	}
	rec.Samples = append(rec.Samples, sample)
	if err := saveChanges(records); err != nil {
		return ChangeView{}, err
	}
	return changeView(*rec, true), nil
}

func changeSamplePhase(rec ChangeRecord, s ChangeSample) string {
	task := rec.Task
	if task.Project != "" && s.Project != "" && !sameChangePath(task.Project, s.Project) ||
		task.Agent != "" && s.Agent != "" && task.Agent != s.Agent ||
		task.Model != "" && s.Model != "" && task.Model != s.Model ||
		task.Kind != "" && s.Kind != "" && task.Kind != s.Kind {
		return "different"
	}
	if task.Project == "" || s.Project == "" || task.Agent == "" || s.Agent == "" || task.Model == "" || s.Model == "" ||
		task.Kind == "" || s.Kind == "" || s.SkillVersion == "" {
		return "unverified"
	}
	switch {
	case s.EndedAt < rec.ApplyStarted && s.SkillVersion == rec.BeforeVersion:
		return "before"
	case s.TaskID != task.TaskID && s.StartedAt > rec.AppliedAt && (rec.UndoneAt == 0 || s.EndedAt < rec.UndoneAt) && s.SkillVersion == rec.AfterVersion:
		return "after"
	default:
		return "unverified"
	}
}

func (p *ChangePeriod) add(s ChangeSample) {
	if p.Tasks == 0 || s.StartedAt < p.Start {
		p.Start = s.StartedAt
	}
	p.End = max(p.End, s.EndedAt)
	p.Tasks++
	if s.Corrections != nil {
		p.TasksWithCorrections++
		p.Corrections += *s.Corrections
	}
	if s.Completed != nil {
		p.TasksWithOutcome++
		if *s.Completed {
			p.Completed++
		}
	}
}

func compareChangeSamples(rec ChangeRecord) ChangeVerification {
	out := ChangeVerification{Status: "pending"}
	if rec.Mode == "manual" {
		out.Status = "manual_pending"
		return out
	}
	if rec.AppliedAt == 0 {
		return out
	}
	for _, s := range rec.Samples {
		switch changeSamplePhase(rec, s) {
		case "before":
			out.Before.add(s)
		case "after":
			out.After.add(s)
		case "different":
			out.Different++
		default:
			out.Unverified++
		}
	}
	before, after := out.Before, out.After
	if min(before.Tasks, after.Tasks) < 2 {
		if out.Different > 0 && after.Tasks == 0 {
			out.Status = "incomparable"
		}
		return out
	}
	// A worse outcome is visible even if the other metric lacks evidence.
	// Improvement requires known corrections and outcomes for all included tasks.
	correctionsKnown := min(before.TasksWithCorrections, after.TasksWithCorrections) >= 2
	outcomesKnown := min(before.TasksWithOutcome, after.TasksWithOutcome) >= 2
	correctionChange := after.Corrections*before.TasksWithCorrections - before.Corrections*after.TasksWithCorrections
	outcomeChange := after.Completed*before.TasksWithOutcome - before.Completed*after.TasksWithOutcome
	switch {
	case correctionsKnown && correctionChange > 0 || outcomesKnown && outcomeChange < 0:
		out.Status = "regressed"
	case before.TasksWithCorrections != before.Tasks || after.TasksWithCorrections != after.Tasks ||
		before.TasksWithOutcome != before.Tasks || after.TasksWithOutcome != after.Tasks:
	case correctionChange < 0 || outcomeChange > 0:
		out.Status = "improved"
	default:
		out.Status = "unchanged"
	}
	return out
}
