package contextops

import (
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"os"
	"path/filepath"
	"strings"
	"time"

	"github.com/google/uuid"
	"github.com/yetone/magpie/internal/filelock"
	"github.com/yetone/magpie/internal/steady"
)

const (
	maxChangeRecords = 512
	maxChangeStore   = 32 << 20
)

var ErrChangeDrift = errors.New("the skill has changed; review the current version before proceeding")

// ChangeTask identifies the reviewed task and the conditions for comparing it
// with later tasks. EndedAt uses Unix seconds.
type ChangeTask struct {
	TaskID  string `json:"taskID"`
	Project string `json:"project"`
	Agent   string `json:"agent"`
	Model   string `json:"model"`
	Kind    string `json:"kind"`
	EndedAt int64  `json:"endedAt"`
}

// ChangeProposal is one independently confirmed change to a skill step, or
// a manual follow-up with no writable target.
type ChangeProposal struct {
	Task     ChangeTask `json:"task"`
	Mode     string     `json:"mode"` // skill | manual
	Skill    string     `json:"skill,omitempty"`
	Before   string     `json:"before,omitempty"`
	After    string     `json:"after,omitempty"`
	Evidence string     `json:"evidence"`
	Advice   string     `json:"advice,omitempty"`
}

// ChangeRecord stores the proposed diff, its execution, and the observations
// obtained separately from the project file and from subsequent tasks.
type ChangeRecord struct {
	ID string `json:"id"`
	ChangeProposal
	Target        string         `json:"target,omitempty"`
	BeforeVersion string         `json:"beforeVersion,omitempty"`
	AfterVersion  string         `json:"afterVersion,omitempty"`
	Status        string         `json:"status"` // preview | applying | applied | undoing | undone | manual_pending
	CreatedAt     int64          `json:"createdAt"`
	ApplyStarted  int64          `json:"applyStarted,omitempty"`
	AppliedAt     int64          `json:"appliedAt,omitempty"`
	UndoneAt      int64          `json:"undoneAt,omitempty"`
	Samples       []ChangeSample `json:"samples,omitempty"`
}

// ChangeView adds the current comparison and the latest observed file version.
type ChangeView struct {
	ChangeRecord
	FileState    string             `json:"fileState,omitempty"` // current | drifted | unknown
	Verification ChangeVerification `json:"verification"`
}

// ChangeFilter limits history to the currently reviewed task or project.
type ChangeFilter struct {
	Task    *ReviewTask
	TaskID  string
	Project string
	Agent   string
}

func changePath() string { return filepath.Join(ConfigDir(), "changes.json") }

func readChangeFile(path string, max int64) ([]byte, error) {
	f, err := os.Open(path)
	if err != nil {
		return nil, err
	}
	defer f.Close()
	data, err := io.ReadAll(io.LimitReader(f, max+1))
	if err != nil {
		return nil, err
	}
	if int64(len(data)) > max {
		return nil, fmt.Errorf("%s exceeds the supported size", filepath.Base(path))
	}
	return data, nil
}

func loadChanges() ([]ChangeRecord, error) {
	data, err := readChangeFile(changePath(), maxChangeStore)
	if errors.Is(err, fs.ErrNotExist) {
		return nil, nil
	}
	if err != nil {
		return nil, err
	}
	var records []ChangeRecord
	if err := json.Unmarshal(data, &records); err != nil {
		return nil, fmt.Errorf("read behavior change history: %w", err)
	}
	if len(records) > maxChangeRecords {
		return nil, errors.New("behavior change history exceeds the supported size")
	}
	return records, nil
}

func saveChanges(records []ChangeRecord) error {
	data, err := json.Marshal(records)
	if err != nil {
		return err
	}
	if len(data) > maxChangeStore {
		return errors.New("behavior change history exceeds the supported size")
	}
	return steady.WriteFile(changePath(), data, 0o600)
}

// Every mutation journals and reads back under the same lock, across both
// GUI windows and Moepie processes sharing the data directory.
func lockChanges() (func(), error) {
	if err := os.MkdirAll(ConfigDir(), 0o700); err != nil {
		return nil, err
	}
	f, err := os.OpenFile(changePath()+".lock", os.O_CREATE|os.O_RDWR, 0o600)
	if err != nil {
		return nil, err
	}
	held, err := filelock.TryLock(f)
	if err != nil || !held {
		f.Close()
		if err == nil {
			err = filelock.ErrHeld
		}
		return nil, err
	}
	return func() {
		filelock.Unlock(f)
		f.Close()
	}, nil
}

func findChange(records []ChangeRecord, id string) (*ChangeRecord, error) {
	for i := range records {
		if records[i].ID == id {
			return &records[i], nil
		}
	}
	return nil, errors.New("behavior change not found")
}

func (task *ChangeTask) normalize() error {
	task.TaskID = strings.TrimSpace(task.TaskID)
	task.Project = strings.TrimSpace(task.Project)
	task.Agent = strings.TrimSpace(task.Agent)
	task.Model = strings.TrimSpace(task.Model)
	task.Kind = strings.TrimSpace(task.Kind)
	if task.TaskID == "" || len(task.TaskID) > 256 || len(task.Project) > 4096 || len(task.Agent) > 256 || len(task.Model) > 256 || len(task.Kind) > 256 {
		return errors.New("task metadata is missing or exceeds the supported length")
	}
	if task.Project != "" {
		if !filepath.IsAbs(task.Project) {
			return errors.New("project must be an absolute path")
		}
		task.Project = filepath.Clean(task.Project)
	}
	if task.EndedAt < 0 || task.EndedAt > time.Now().Unix() {
		return errors.New("task end time must be in the past")
	}
	return nil
}

// PreviewChange saves the exact candidate and version a separate confirmation
// can apply. Manual proposals preserve the recommendation and evidence alone.
func PreviewChange(in ChangeProposal) (ChangeView, error) {
	if err := in.Task.normalize(); err != nil {
		return ChangeView{}, err
	}
	in.Evidence = strings.TrimSpace(in.Evidence)
	in.Advice = strings.TrimSpace(in.Advice)
	if in.Evidence == "" || len(in.Evidence) > 2000 || len(in.Advice) > 2000 {
		return ChangeView{}, errors.New("enter an evidence reference or short explanation of up to 2000 bytes")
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
	if len(records) == maxChangeRecords {
		return ChangeView{}, errors.New("behavior change history is full")
	}
	rec := ChangeRecord{ID: uuid.NewString(), ChangeProposal: in, CreatedAt: time.Now().Unix()}
	switch in.Mode {
	case "manual":
		if in.Advice == "" || in.Skill != "" || in.Before != "" || in.After != "" {
			return ChangeView{}, errors.New("enter a manual action and its target in the advice field")
		}
		rec.Status = "manual_pending"
	case "skill":
		if in.Task.EndedAt == 0 || in.Advice != "" {
			return ChangeView{}, errors.New("a completed task is required to preview a skill edit")
		}
		if err := prepareSkillChange(&rec); err != nil {
			return ChangeView{}, err
		}
		rec.Status = "preview"
	default:
		return ChangeView{}, errors.New("unsupported change type")
	}
	for i := len(records) - 1; i >= 0; i-- {
		previous := records[i]
		if previous.ChangeProposal == rec.ChangeProposal && previous.Status == rec.Status && previous.BeforeVersion == rec.BeforeVersion {
			return changeView(previous, false), nil
		}
	}
	if err := saveChanges(append(records, rec)); err != nil {
		return ChangeView{}, err
	}
	return changeView(rec, false), nil
}

// ListChanges returns the newest saved entries first. File versions are
// refreshed when viewing a task, since this is where apply and undo are done.
func ListChanges(filter ChangeFilter, limit int) ([]ChangeView, error) {
	if limit <= 0 || limit > 100 {
		limit = 100
	}
	records, err := loadChanges()
	if err != nil {
		return nil, err
	}
	out := make([]ChangeView, 0, min(len(records), limit))
	for i := len(records) - 1; i >= 0 && len(out) < limit; i-- {
		rec := records[i]
		if filter.Task != nil && !filter.Task.Includes(rec.Task.TaskID) ||
			filter.TaskID != "" && rec.Task.TaskID != filter.TaskID ||
			filter.Project != "" && !sameChangePath(rec.Task.Project, filter.Project) ||
			filter.Agent != "" && rec.Task.Agent != filter.Agent {
			continue
		}
		out = append(out, changeView(rec, filter.Task != nil || filter.TaskID != ""))
	}
	return out, nil
}

func changeView(rec ChangeRecord, checkFile bool) ChangeView {
	view := ChangeView{ChangeRecord: rec, Verification: compareChangeSamples(rec)}
	if !checkFile || rec.Mode != "skill" {
		return view
	}
	view.FileState = "unknown"
	skill, err := openChangeSkill(rec.Task, rec.Skill)
	if err != nil {
		return view
	}
	defer skill.Close()
	if !sameChangePath(skill.path, rec.Target) {
		return view
	}
	version, err := skill.version()
	if err != nil {
		return view
	}
	view.FileState = "drifted"
	expected := rec.BeforeVersion
	if rec.Status == "applied" || rec.Status == "undoing" {
		expected = rec.AfterVersion
	}
	if version == expected || (rec.Status == "applying" || rec.Status == "undoing") && (version == rec.BeforeVersion || version == rec.AfterVersion) {
		view.FileState = "current"
	}
	return view
}

func ApplyChange(id string) (ChangeView, error) { return runSkillChange(id, false) }
func UndoChange(id string) (ChangeView, error)  { return runSkillChange(id, true) }

func runSkillChange(id string, undo bool) (ChangeView, error) {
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
	ready, writing, done := "preview", "applying", "applied"
	from, to := rec.BeforeVersion, rec.AfterVersion
	before, after := rec.Before, rec.After
	if undo {
		ready, writing, done = "applied", "undoing", "undone"
		from, to = to, from
		before, after = after, before
	}
	if rec.Mode != "skill" {
		return ChangeView{}, errors.New("this change requires manual handling")
	}
	if rec.Status == done {
		return changeView(*rec, true), nil
	}
	if rec.Status != ready && rec.Status != writing {
		return ChangeView{}, errors.New("this change is not ready for that action")
	}
	skill, err := openChangeSkill(rec.Task, rec.Skill)
	if err != nil {
		return ChangeView{}, err
	}
	defer skill.Close()
	if !sameChangePath(skill.path, rec.Target) {
		return ChangeView{}, ErrChangeDrift
	}
	current, info, err := skill.read()
	if err != nil {
		return ChangeView{}, err
	}
	version := changeVersion(current)
	switch {
	case version == to && rec.Status == writing:
		// Resume after a process stopped between replacing the file and
		// saving the result. Only the journal's exact desired version counts.
	case version == from:
		next, err := replaceSkillStep(current, before, after)
		if err != nil {
			return ChangeView{}, err
		}
		if changeVersion(next) != to {
			return ChangeView{}, ErrChangeDrift
		}
		if rec.Status == ready {
			if !undo {
				rec.ApplyStarted = time.Now().Unix()
			}
			rec.Status = writing
			if err := saveChanges(records); err != nil {
				return ChangeView{}, err
			}
		}
		if err := skill.replace(info, from, next); err != nil {
			return ChangeView{}, err
		}
	default:
		return ChangeView{}, ErrChangeDrift
	}
	version, err = skill.version()
	if err != nil {
		return ChangeView{}, err
	}
	if version != to {
		return ChangeView{}, ErrChangeDrift
	}
	rec.Status = done
	if undo {
		rec.UndoneAt = time.Now().Unix()
	} else {
		rec.AppliedAt = time.Now().Unix()
	}
	if err := saveChanges(records); err != nil {
		return ChangeView{}, err
	}
	return changeView(*rec, true), nil
}
