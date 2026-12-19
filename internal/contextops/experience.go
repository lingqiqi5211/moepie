package contextops

// A session is a source, not a unit of measurement. A task owns one or
// more goals, including continuations from other agents. Store locations
// and digests, never transcript text. The UI reads evidence on demand.
import (
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"slices"
	"strconv"
	"strings"
	"time"

	"github.com/yetone/magpie/internal/edit"
	"github.com/yetone/magpie/internal/filelock"
	"github.com/yetone/magpie/internal/sessions"
)

const (
	MaxReviewSources = 400
	MaxReviewBatch   = 12
	MaxReviewParts   = 500
	maxReviewBytes   = 32 << 20
	DefaultStandard  = "local-1"
)

// A position is absolute in the transcript. Deleted or edited evidence
// cannot be replaced by unrelated text at the same position.
type ReviewPoint struct {
	Index  int    `json:"index"`
	Digest string `json:"digest"`
}

type Goal struct {
	Ref          string       `json:"ref"`
	Ask          ReviewPoint  `json:"ask"`
	Reply        *ReviewPoint `json:"reply,omitempty"`
	Model        string       `json:"model,omitempty"`
	Signal       string       `json:"signal,omitempty"`
	Correction   bool         `json:"correction,omitempty"`
	Fingerprint  string       `json:"fingerprint"`
	At           int64        `json:"at"`
	SessionStart int64        `json:"sessionStart,omitempty"`
}

type TaskJudgment struct {
	At       int64  `json:"at"`
	Standard string `json:"standard"`
	Revision int    `json:"revision"`
	State    string `json:"state"`
}

type TaskFeedback struct {
	At       int64  `json:"at"`
	Field    string `json:"field"`
	Value    string `json:"value"`
	Revision int    `json:"revision"`
}

type ReviewRequest struct {
	ID   string    `json:"id"`
	Ref  string    `json:"ref"`
	Time time.Time `json:"time"`
}

type ReviewTask struct {
	ID        string          `json:"taskID"`
	Project   string          `json:"project"`
	Kind      string          `json:"kind"`
	EndedAt   int64           `json:"endedAt"`
	Revision  int             `json:"revision"`
	Goals     []Goal          `json:"goals"`
	Feedback  []TaskFeedback  `json:"feedback,omitempty"`
	Judgments []TaskJudgment  `json:"judgments,omitempty"`
	Requests  []ReviewRequest `json:"requests,omitempty"`
}

type ReviewCursor struct {
	Modified int64       `json:"modified"`
	Next     int         `json:"next"`
	Done     bool        `json:"done"`
	TaskID   string      `json:"taskID"`
	Last     ReviewPoint `json:"last"`
}

type ReviewRun struct {
	At        int64             `json:"at"`
	Processed int               `json:"processed"`
	Active    int               `json:"active"`
	Pending   int               `json:"pending"`
	Failed    int               `json:"failed"`
	Skipped   int               `json:"skipped"`
	Automatic bool              `json:"automatic"`
	Project   string            `json:"project,omitempty"`
	Errors    map[string]string `json:"errors,omitempty"`
}

type ReviewBook struct {
	Version   int                      `json:"version"`
	Plan      bool                     `json:"plan"`
	Project   string                   `json:"project,omitempty"`
	Cursors   map[string]ReviewCursor  `json:"cursors"`
	Tasks     map[string]*ReviewTask   `json:"tasks"`
	Standards []StandardChange         `json:"standards,omitempty"`
	Runs      []ReviewRun              `json:"runs,omitempty"`
	Reports   []ReviewSnapshot         `json:"reports,omitempty"`
	Flags     map[string]ReviewRequest `json:"flags,omitempty"`
}

func digest(text string) string {
	h := sha256.Sum256([]byte(text))
	return hex.EncodeToString(h[:16])
}

func reviewFile() string { return filepath.Join(ConfigDir(), "experience.json") }

func ReadReviewBook() (*ReviewBook, error) {
	book := &ReviewBook{Version: 1, Tasks: map[string]*ReviewTask{}, Cursors: map[string]ReviewCursor{}}
	b, err := readChangeFile(reviewFile(), maxReviewBytes)
	if errors.Is(err, fs.ErrNotExist) {
		return book, nil
	}
	if err != nil {
		return nil, err
	}
	var saved ReviewBook
	if err := json.Unmarshal(b, &saved); err != nil {
		return nil, fmt.Errorf("read review history: %w", err)
	}
	if saved.Version != 1 || saved.Tasks == nil || saved.Cursors == nil {
		return nil, errors.New("invalid review history")
	}
	for id, task := range saved.Tasks {
		if task == nil || task.ID != id || len(task.Goals) == 0 {
			return nil, errors.New("invalid review task")
		}
	}
	return &saved, nil
}

// UpdateReviewBook rereads under the shared file lock. Callers do all
// session IO outside the lock and validate the cursor before committing.
func UpdateReviewBook(update func(*ReviewBook) error) error {
	unlock, held := filelock.Lock(reviewFile()+".lock", filelock.Wait)
	if !held {
		return filelock.ErrHeld
	}
	defer unlock()
	book, err := ReadReviewBook()
	if err != nil {
		return err
	}
	if err := update(book); err != nil {
		return err
	}
	b, err := json.Marshal(book)
	if err != nil {
		return err
	}
	if len(b) > maxReviewBytes {
		return errors.New("review history full, remove old reviews before continuing")
	}
	if err := os.MkdirAll(ConfigDir(), 0o700); err != nil {
		return err
	}
	return edit.WriteAtomic(reviewFile(), b)
}

func PointFor(i int, p sessions.Part) ReviewPoint {
	return ReviewPoint{Index: i, Digest: digest(p.Role + "\x00" + p.Kind + "\x00" + p.Text)}
}

func containsCue(text string, cues ...string) bool {
	for _, cue := range cues {
		if strings.Contains(text, cue) {
			return true
		}
	}
	return false
}

// Cues only propose a review. A question, a new requirement and silence
// are not user ratings. No literal phrase can confirm a failure.
func feedbackCue(text string) string {
	switch {
	case containsCue(text, "没听懂", "理解错", "搞错了", "不是这个意思", "不是我要", "you misunderstood", "not what i meant"):
		return "intent"
	case containsCue(text, "没按", "我说过", "明明说", "已经说过", "我让你", "说了不要", "i already said", "i told you", "you ignored"):
		return "ignored"
	case containsCue(text, "不符合预期", "没达到预期", "达不到预期", "还是不对", "做错了", "没做好", "降智", "still wrong", "not good enough"):
		return "quality"
	case containsCue(text, "漏了", "少了", "还缺", "you missed", "missing "):
		return "missing"
	case containsCue(text, "再加", "另外", "补充一下", "also add", "in addition"):
		return "addition"
	case containsCue(text, "重做", "再试一次", "重新来", "try again", "redo "):
		return "retry"
	}
	return ""
}

func goalKind(text string) string {
	switch {
	case containsCue(text, "排查", "排障", "报错", "debug", "diagnose"):
		return "debug"
	case containsCue(text, "复盘", "审查", "评估", "review"):
		return "review"
	case containsCue(text, "实现", "改动", "修改", "修复", "implement", "fix "):
		return "change"
	case containsCue(text, "写一", "文档", "write ", "draft "):
		return "writing"
	}
	return "other"
}

func goalID(ref string, index int) string { return digest(ref + "\x00" + strconv.Itoa(index)) }

func (t *ReviewTask) Field(field string) string {
	for i := len(t.Feedback) - 1; i >= 0; i-- {
		if f := t.Feedback[i]; f.Field == field {
			return f.Value
		}
	}
	return ""
}

// Explicit corrections stay on their original turns when a task is regrouped.
func (t *ReviewTask) Corrections() int {
	n := 0
	for _, g := range t.Goals {
		if g.Correction {
			n++
		}
	}
	return n
}

// The first turn of a merged continuation can still be referenced by a
// saved change. Splitting it again restores the same ID.
func (t *ReviewTask) Includes(id string) bool {
	if t.ID == id {
		return true
	}
	for _, g := range t.Goals[1:] {
		if goalID(g.Ref, g.Ask.Index) == id {
			return true
		}
	}
	return false
}

func (b *ReviewBook) ResolveTask(id string) *ReviewTask {
	if t := b.Tasks[id]; t != nil {
		return t
	}
	if len(id) == 32 {
		for _, t := range b.Tasks {
			if t.Includes(id) {
				return t
			}
		}
	}
	return nil
}

func (t *ReviewTask) HasAgent(agent string) bool {
	if agent == "" {
		return true
	}
	for _, g := range t.Goals {
		if strings.HasPrefix(g.Ref, agent+":") {
			return true
		}
	}
	return false
}

func (t *ReviewTask) Scope() string {
	// A change of model, harness or project requires fresh evidence.
	if t.Project == "" || len(t.Goals) == 0 || t.Goals[0].Model == "" {
		return ""
	}
	first := t.Goals[0]
	agent, _, _ := strings.Cut(first.Ref, ":")
	for _, g := range t.Goals[1:] {
		if !strings.HasPrefix(g.Ref, agent+":") || g.Reply != nil && g.Model != first.Model {
			return ""
		}
	}
	return digest(strings.Join([]string{t.Project, t.Kind, agent, first.Model}, "\x00"))
}

func (t *ReviewTask) verdict(rule Standard) string {
	if t.Field("experience") == "miss" || t.Field("acceptance") == "failed" {
		return "confirmed"
	}
	if v := t.Field("experience"); v == "met" || v == "changed" {
		return "excluded"
	}
	if len(t.Requests) > 0 || t.Corrections() > 0 || rule.flags(t) {
		return "pending"
	}
	return "unknown"
}

func (t *ReviewTask) judge(now time.Time, rule Standard) {
	j := TaskJudgment{At: now.Unix(), Revision: t.Revision, Standard: rule.Version, State: t.verdict(rule)}
	if n := len(t.Judgments); n > 0 {
		last := t.Judgments[n-1]
		if last.Revision == j.Revision && last.Standard == j.Standard && last.State == j.State {
			return
		}
	}
	t.Judgments = append(t.Judgments, j)
}

// Ingest takes an overlapping part to verify the cursor on resume. An
// edited transcript must not quietly inherit an unrelated user's rating.
func (b *ReviewBook) Ingest(s sessions.Session, project string, tr sessions.Transcript, before ReviewCursor, now time.Time) error {
	ref := sessions.SessionRef(s)
	c := b.Cursors[ref]
	if c != before {
		return errors.New("session was reviewed elsewhere, refresh and retry")
	}
	if c.Done && c.Modified == s.Last.UnixNano() {
		return nil
	}
	if c.Next > 0 {
		if len(tr.Parts) == 0 || tr.From != c.Next-1 || c.Last != PointFor(tr.From, tr.Parts[0]) {
			return errors.New("review source changed at checkpoint")
		}
		tr.From++
		tr.Parts = tr.Parts[1:]
	}
	if tr.From != c.Next || (len(tr.Parts) == 0 && (tr.Cut || c.Next == 0)) {
		return errors.New("missing review source")
	}
	if len(tr.Parts) > MaxReviewParts {
		tr.Parts, tr.Cut = tr.Parts[:MaxReviewParts], true
	}
	task := b.Tasks[c.TaskID]
	if task != nil && task.Project != project {
		return errors.New("session project changed at checkpoint")
	}
	changed := make(map[*ReviewTask]bool)
	for i, p := range tr.Parts {
		point := PointFor(tr.From+i, p)
		c.Next, c.Last = point.Index+1, point
		if p.Kind != "text" || strings.TrimSpace(p.Text) == "" {
			continue
		}
		switch p.Role {
		case "user":
			text := strings.ToLower(strings.TrimSpace(p.Text))
			if task == nil || strings.HasPrefix(text, "新任务") || strings.HasPrefix(text, "另一个任务") || strings.HasPrefix(text, "new task") {
				id := goalID(ref, point.Index)
				task = &ReviewTask{ID: id, Project: project, Kind: goalKind(text)}
				b.Tasks[id], c.TaskID = task, id
			}
			g := Goal{Ref: ref, Ask: point, Fingerprint: digest(strings.Join(strings.Fields(text), " ")), At: s.Last.Unix()}
			if !s.Start.IsZero() {
				g.SessionStart = s.Start.Unix()
			}
			if len(task.Goals) > 0 {
				g.Signal = feedbackCue(text)
				if g.Signal == "" && task.Goals[len(task.Goals)-1].Fingerprint == g.Fingerprint {
					g.Signal = "retry"
				}
			}
			task.Goals = append(task.Goals, g)
		case "assistant":
			if task == nil {
				continue
			}
			i := len(task.Goals) - 1
			for i >= 0 && task.Goals[i].Ref != ref {
				i--
			}
			if i < 0 {
				continue
			}
			task.Goals[i].Reply, task.Goals[i].Model = &point, p.Model
		default:
			continue
		}
		task.EndedAt = max(task.EndedAt, s.Last.Unix())
		changed[task] = true
	}
	c.Done, c.Modified = !tr.Cut, s.Last.UnixNano()
	b.Cursors[ref] = c
	if c.Done && task != nil && len(b.Flags) > 0 && b.singleSourceTask(ref) == task {
		for _, req := range b.PendingRequests(task) {
			if req.Ref == ref && req.Time.UnixNano() <= c.Modified {
				task.Requests = append(task.Requests, req)
				delete(b.Flags, req.ID)
				changed[task] = true
			}
		}
	}
	for t := range changed {
		t.Revision++
		t.judge(now, b.standard(t.Scope()))
	}
	return nil
}

func (t *ReviewTask) hasSource(ref string) bool {
	return slices.ContainsFunc(t.Goals, func(g Goal) bool { return g.Ref == ref })
}

// A cursor says where to resume reading, not which task a request served.
func (b *ReviewBook) singleSourceTask(ref string) *ReviewTask {
	var only *ReviewTask
	for _, t := range b.Tasks {
		if t.hasSource(ref) {
			if only != nil {
				return nil
			}
			only = t
		}
	}
	return only
}

func (b *ReviewBook) PendingRequests(t *ReviewTask) []ReviewRequest {
	var pending []ReviewRequest
	for _, req := range b.Flags {
		if t.hasSource(req.Ref) {
			pending = append(pending, req)
		}
	}
	slices.SortFunc(pending, func(a, z ReviewRequest) int { return strings.Compare(a.ID, z.ID) })
	return pending
}

func (b *ReviewBook) FlagRequest(ref string, id int64, at, now time.Time) error {
	if id <= 0 || ref == "" || at.IsZero() {
		return errors.New("invalid request")
	}
	key := strconv.FormatInt(id, 10)
	for _, t := range b.Tasks {
		for _, req := range t.Requests {
			if req.ID == key {
				if req.Ref != ref {
					return errors.New("request already belongs to another session")
				}
				return nil
			}
		}
	}
	if b.Flags == nil {
		b.Flags = map[string]ReviewRequest{}
	}
	if target, ok := b.Flags[key]; ok {
		if target.Ref != ref {
			return errors.New("request already belongs to another session")
		}
		return nil
	}
	if len(b.Flags) >= 1000 {
		return errors.New("too many unlinked requests")
	}
	b.Flags[key] = ReviewRequest{ID: key, Ref: ref, Time: at}
	if c := b.Cursors[ref]; c.Done && at.UnixNano() <= c.Modified {
		if t := b.singleSourceTask(ref); t != nil {
			return b.Edit(ReviewEdit{TaskID: t.ID, Revision: t.Revision, Field: "request", Value: key}, now)
		}
	}
	return nil
}

// Mutations address the exact task revision displayed to the user.
type ReviewEdit struct {
	TaskID        string `json:"taskID"`
	Revision      int    `json:"revision"`
	Field         string `json:"field"`
	Value         string `json:"value"`
	OtherRevision int    `json:"otherRevision"`
}

var reviewValues = map[string][]string{
	"experience": {"miss", "met", "changed", ""},
	"acceptance": {"failed", "passed", ""},
	"outcome":    {"recovered", "takeover", "abandoned", ""},
	"kind":       {"debug", "review", "change", "writing", "other"},
}

func (b *ReviewBook) Edit(e ReviewEdit, now time.Time) error {
	t := b.Tasks[e.TaskID]
	if t == nil || t.Revision != e.Revision {
		return errors.New("review changed, refresh and retry")
	}
	switch e.Field {
	case "merge":
		src := b.Tasks[e.Value]
		if src == nil || src.Revision != e.OtherRevision || src == t || t.Project == "" || t.Project != src.Project {
			return errors.New("choose a continuation in the same project")
		}
		for _, field := range []string{"experience", "acceptance", "outcome"} {
			if a, z := t.Field(field), src.Field(field); a != "" && z != "" && a != z {
				return errors.New("resolve conflicting feedback before combining tasks")
			}
		}
		t.Goals = append(t.Goals, src.Goals...)
		t.Requests = append(t.Requests, src.Requests...)
		t.EndedAt = max(t.EndedAt, src.EndedAt)
		// A withdrawn rating on the continuation cannot clear the original's rating.
		merged := make(map[string]string)
		for _, field := range []string{"experience", "acceptance", "outcome"} {
			if t.Field(field) != "" && src.Field(field) == "" {
				merged[field] = t.Field(field)
			}
		}
		t.Feedback = append(t.Feedback, src.Feedback...)
		for field, value := range merged {
			if t.Field(field) == "" {
				t.Feedback = append(t.Feedback, TaskFeedback{At: now.Unix(), Field: field, Value: value, Revision: t.Revision + 1})
			}
		}
		t.Judgments = append(t.Judgments, src.Judgments...)
		for ref, c := range b.Cursors {
			if c.TaskID == src.ID {
				c.TaskID = t.ID
				b.Cursors[ref] = c
			}
		}
		delete(b.Tasks, src.ID)
	case "split":
		i, err := strconv.Atoi(e.Value)
		if err != nil || i <= 0 || i >= len(t.Goals) {
			return errors.New("choose the first turn of the next task")
		}
		g := t.Goals[i]
		id := goalID(g.Ref, g.Ask.Index)
		if b.Tasks[id] != nil {
			return errors.New("task already exists")
		}
		part := &ReviewTask{ID: id, Project: t.Project, Kind: t.Kind, Goals: slices.Clone(t.Goals[i:]), Revision: 1}
		part.Goals[0].Signal = ""
		t.Goals = t.Goals[:i]
		t.EndedAt = 0
		for _, g := range t.Goals {
			t.EndedAt = max(t.EndedAt, g.At)
		}
		for _, g := range part.Goals {
			part.EndedAt = max(part.EndedAt, g.At)
			if c := b.Cursors[g.Ref]; c.TaskID == t.ID {
				c.TaskID = id
				b.Cursors[g.Ref] = c
			}
		}
		// With two goals from the same session, only the user can decide
		// which one the selected request belongs to.
		kept := t.Requests[:0]
		for _, req := range t.Requests {
			switch {
			case !part.hasSource(req.Ref):
				kept = append(kept, req)
			case !t.hasSource(req.Ref):
				part.Requests = append(part.Requests, req)
			default:
				if b.Flags == nil {
					b.Flags = map[string]ReviewRequest{}
				}
				b.Flags[req.ID] = req
			}
		}
		t.Requests = kept
		part.judge(now, b.standard(part.Scope()))
		b.Tasks[id] = part
	case "correction", "uncorrect":
		i, err := strconv.Atoi(e.Value)
		if err != nil || i < 0 || i >= len(t.Goals) || i == 0 && e.Field == "correction" {
			return errors.New("select a follow-up turn")
		}
		t.Goals[i].Correction = e.Field == "correction"
	case "request", "dismissRequest":
		req, ok := b.Flags[e.Value]
		if !ok || !t.hasSource(req.Ref) {
			return errors.New("request is no longer pending for this session")
		}
		if e.Field == "request" {
			t.Requests = append(t.Requests, req)
		}
		delete(b.Flags, e.Value)
	case "unlinkRequest":
		i := slices.IndexFunc(t.Requests, func(req ReviewRequest) bool { return req.ID == e.Value })
		if i < 0 {
			return errors.New("request not linked to this task")
		}
		if b.Flags == nil {
			b.Flags = map[string]ReviewRequest{}
		}
		b.Flags[e.Value] = t.Requests[i]
		t.Requests = slices.Delete(t.Requests, i, i+1)
	default:
		values, ok := reviewValues[e.Field]
		if !ok || !slices.Contains(values, e.Value) {
			return errors.New("unknown review decision")
		}
		if t.Field(e.Field) == e.Value && e.Field != "kind" {
			return nil
		}
		if e.Field == "kind" {
			t.Kind = e.Value
		}
	}
	t.Revision++
	t.Feedback = append(t.Feedback, TaskFeedback{At: now.Unix(), Field: e.Field, Value: e.Value, Revision: t.Revision})
	t.judge(now, b.standard(t.Scope()))
	return nil
}
