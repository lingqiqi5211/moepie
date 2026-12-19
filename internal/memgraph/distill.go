package memgraph

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"sync/atomic"
	"time"
	"unicode"

	"github.com/yetone/magpie/internal/contextops"
	"github.com/yetone/magpie/internal/edit"
	"github.com/yetone/magpie/internal/filelock"
)

const (
	distillTranscriptBudget = 24_000
	maxProposalsPerSession  = 5
	conflictImportanceFloor = 0.75
)

var cursorsMu = filelock.Mutex{
	Path: func() string { return filepath.Join(contextops.ConfigDir(), "cursors.lock") },
}

// DistillSessionInput represents one finished conversation ready for distillation.
type DistillSessionInput struct {
	SessionRef  string // "agent:id"
	Space       string
	UserText    string // concatenated user turns for quote verification
	Transcript  string // user + assistant conversation text (tools omitted)
	Modified    time.Time
	Sensitivity contextops.Sensitivity
}

// DistillCandidate is the structured JSON schema returned by the curator model.
type DistillCandidate struct {
	Action      string   `json:"action"` // ADD | EVOLVE | SKIP
	Title       string   `json:"title"`
	Body        string   `json:"body"`
	Space       string   `json:"space,omitempty"`
	Kind        string   `json:"kind"`
	Tags        []string `json:"tags,omitempty"`
	Importance  float64  `json:"importance"`
	TargetID    string   `json:"target_id,omitempty"`
	SourceQuote string   `json:"source_quote"`
	Reason      string   `json:"reason,omitempty"`
}

// DistillOutcome summarizes the 4-way adjudication result for one or more sessions.
type DistillOutcome struct {
	Scanned   int       `json:"scanned"`
	Added     int       `json:"added"`
	Evolved   int       `json:"evolved"`
	Conflicts int       `json:"conflicts"`
	Skipped   int       `json:"skipped"`
	Errors    int       `json:"errors"`
	LastError string    `json:"lastError,omitempty"`
	Finished  time.Time `json:"finished"`
}

// DistillProgress tracks an in-flight batch run for UI polling & Stop control.
type DistillProgress struct {
	Running bool            `json:"running"`
	Done    int             `json:"done"`
	Total   int             `json:"total"`
	LastRun *DistillOutcome `json:"lastRun,omitempty"`
}

type cursorState struct {
	Marks   map[string]int64 `json:"marks,omitempty"` // sessionRef -> modified unix sec
	LastRun *DistillOutcome  `json:"lastRun,omitempty"`
}

var (
	distillRunMu sync.Mutex
	distillBusy  atomic.Bool
	distillDone  atomic.Int64
	distillTotal atomic.Int64
	distillStop  context.CancelFunc
)

func cursorsPath() string { return filepath.Join(contextops.ConfigDir(), "cursors.json") }

func loadCursorsUnlocked() (*cursorState, error) {
	st := &cursorState{Marks: map[string]int64{}}
	b, err := os.ReadFile(cursorsPath())
	if errors.Is(err, fs.ErrNotExist) {
		return st, nil
	}
	if err != nil {
		return nil, err
	}
	if err := json.Unmarshal(b, st); err != nil {
		return nil, err
	}
	if st.Marks == nil {
		st.Marks = map[string]int64{}
	}
	return st, nil
}

func saveCursorsUnlocked(st *cursorState) error {
	if err := os.MkdirAll(contextops.ConfigDir(), 0o700); err != nil {
		return err
	}
	b, err := json.MarshalIndent(st, "", "  ")
	if err != nil {
		return err
	}
	b = append(b, '\n')
	return edit.WriteAtomic(cursorsPath(), b)
}

// Distilling reports whether an asynchronous distillation batch is currently running.
func Distilling() bool { return distillBusy.Load() }

// CursorMarks returns a snapshot of sessionRef -> last distilled unix timestamp,
// letting callers check many sessions without re-reading cursors.json per session.
func CursorMarks() map[string]int64 {
	cursorsMu.Lock()
	defer cursorsMu.Unlock()
	st, err := loadCursorsUnlocked()
	if err != nil {
		return map[string]int64{}
	}
	out := make(map[string]int64, len(st.Marks))
	for k, v := range st.Marks {
		out[k] = v
	}
	return out
}

// IsSessionMarked returns true when sessionRef has already been distilled at modTime.
func IsSessionMarked(sessionRef string, modTime time.Time) bool {
	cursorsMu.Lock()
	defer cursorsMu.Unlock()
	st, err := loadCursorsUnlocked()
	if err != nil {
		return false
	}
	prev, ok := st.Marks[sessionRef]
	return ok && prev >= modTime.Unix()
}

// GetDistillProgress reports live distillation status and the last finished run.
func GetDistillProgress() DistillProgress {
	cursorsMu.Lock()
	st, _ := loadCursorsUnlocked()
	cursorsMu.Unlock()
	p := DistillProgress{
		Running: distillBusy.Load(),
		Done:    int(distillDone.Load()),
		Total:   int(distillTotal.Load()),
	}
	if st != nil {
		p.LastRun = st.LastRun
	}
	return p
}

// StopDistill cancels an in-flight batch distillation cleanly.
func StopDistill() {
	distillRunMu.Lock()
	cancel := distillStop
	distillRunMu.Unlock()
	if cancel != nil {
		cancel()
	}
}

// bare normalizes text to lowercase letters/digits/CJK runes for quote grounding.
func bare(s string) string {
	var b strings.Builder
	for _, r := range strings.ToLower(s) {
		if unicode.IsLetter(r) || unicode.IsDigit(r) || isCJK(r) {
			b.WriteRune(r)
		}
	}
	return b.String()
}

// quoteGrounded verifies that the proposed source_quote actually appeared in
// what the user wrote, filtering out assistant system-prompt echoes.
func quoteGrounded(quote, userText string) bool {
	qb := bare(quote)
	if len([]rune(qb)) < 4 {
		return false
	}
	ub := bare(userText)
	if ub == "" {
		return false
	}
	return strings.Contains(ub, qb)
}

func truncateHeadTail(s string, budget int) string {
	runes := []rune(s)
	if len(runes) <= budget {
		return s
	}
	head := budget * 4 / 10
	tail := budget - head
	return string(runes[:head]) + "\n\n...[truncated middle]...\n\n" + string(runes[len(runes)-tail:])
}

const distillSystemPrompt = `You are a conservative knowledge curator extracting durable memories from a finished coding conversation.
Return ONLY a JSON array of 0 to 5 items. No prose, no markdown fences.
Each item has fields:
- action: "ADD" or "EVOLVE" (omit low-value chatter)
- title: concise title (<= 60 chars)
- body: clear durable fact, preference, rule, or procedure
- kind: one of profile | preference | rule | reference | fact | procedure | episode
- tags: short lowercase tags
- importance: 0.3 to 1.0
- target_id: existing memory id when action is "EVOLVE"
- source_quote: exact short phrase copied verbatim from what the USER wrote (required)
- reason: brief note when evolving or updating an existing item

Rules:
1. Extract only durable insights grounded in the user's own words.
2. Do not save transient debugging output or project-specific rules already kept in AGENTS.md/CLAUDE.md.
3. If nothing durable was stated, return [].`

func extractJSONArray(raw string) ([]DistillCandidate, error) {
	s := strings.TrimSpace(raw)
	if start := strings.IndexByte(s, '['); start >= 0 {
		if end := strings.LastIndexByte(s, ']'); end > start {
			s = s[start : end+1]
		}
	}
	var out []DistillCandidate
	if err := json.Unmarshal([]byte(s), &out); err != nil {
		return nil, fmt.Errorf("parse curator json: %w", err)
	}
	return out, nil
}

// DistillSession analyzes one finished conversation through PrivacyGate and
// SideJobComplete, then runs 4-way adjudication (SKIP / ADD / EVOLVE / CONFLICT).
func DistillSession(
	ctx context.Context,
	in DistillSessionInput,
	modelOrGroup string,
	effort string,
	complete contextops.SideJobComplete,
	gate contextops.PrivacyGate,
) (DistillOutcome, error) {
	var out DistillOutcome
	if complete == nil {
		return out, errors.New("no model completion function configured")
	}
	if gate == nil {
		gate = contextops.DefaultPrivacyGate{}
	}
	sens := in.Sensitivity
	if sens == "" {
		sens = contextops.SensitivityNormal
	}

	transcript := truncateHeadTail(strings.TrimSpace(in.Transcript), distillTranscriptBudget)
	if transcript == "" {
		out.Skipped++
		return out, nil
	}

	cleanTranscript, restore, err := gate.Sanitize(ctx, transcript, sens, true)
	if err != nil {
		out.Errors++
		out.LastError = err.Error()
		return out, err
	}

	space := NormalizeSpace(in.Space)
	existingRes, _ := Search(SearchQuery{Space: space, Status: StatusActive, Limit: 60})
	existingGlobal, _ := Search(SearchQuery{Space: GlobalSpace, Status: StatusActive, Limit: 40})
	existingByID := map[string]*Memory{}
	var existingList []*Memory
	var contextBuf strings.Builder
	maxExistingSens := contextops.SensitivityNormal
	for _, h := range append(existingRes.Hits, existingGlobal.Hits...) {
		m := h.Memory
		if _, seen := existingByID[m.ID]; seen {
			continue
		}
		cp := m
		existingByID[m.ID] = &cp
		existingList = append(existingList, &cp)
		// Never leak local-only memories into remote curator prompts.
		if m.Sensitivity == contextops.SensitivityLocalOnly {
			continue
		}
		if m.Sensitivity == contextops.SensitivityMasked {
			maxExistingSens = contextops.SensitivityMasked
		}
		fmt.Fprintf(&contextBuf, "- [%s | %s | imp=%.2f | fixed=%v] %s: %s\n", m.ID, m.Kind, m.Importance, m.Fixed, m.Title, strings.Join(strings.Fields(m.Body), " "))
	}

	cleanExisting := ""
	var restoreExisting func(string) string
	if contextBuf.Len() > 0 {
		cleanExisting, restoreExisting, err = gate.Sanitize(ctx, contextBuf.String(), maxExistingSens, true)
		if err != nil {
			out.Errors++
			out.LastError = err.Error()
			return out, err
		}
	}

	userMsg := fmt.Sprintf("Space: %s\n\nExisting memories:\n%s\n\nConversation:\n%s", space, cleanExisting, cleanTranscript)
	reply, err := complete(ctx, modelOrGroup, effort, distillSystemPrompt, userMsg)
	if err != nil {
		out.Errors++
		out.LastError = err.Error()
		return out, err
	}
	if restore != nil {
		reply = restore(reply)
	}
	if restoreExisting != nil {
		reply = restoreExisting(reply)
	}

	cands, err := extractJSONArray(reply)
	if err != nil {
		out.Errors++
		out.LastError = err.Error()
		return out, err
	}
	if len(cands) > maxProposalsPerSession {
		cands = cands[:maxProposalsPerSession]
	}

	storeMu.Lock()
	meta, _ := loadMetaUnlocked()
	storeMu.Unlock()

	out.Scanned = 1
	evolvedTo := map[string]*Memory{}
	for _, c := range cands {
		act := strings.ToUpper(strings.TrimSpace(c.Action))
		if act == "SKIP" || (strings.TrimSpace(c.Title) == "" && strings.TrimSpace(c.Body) == "") {
			out.Skipped++
			continue
		}
		// Grounding check: quote must appear in what the user actually wrote.
		if !quoteGrounded(c.SourceQuote, in.UserText) {
			out.Skipped++
			continue
		}
		// Skip texts previously dismissed by the user.
		sig := textSignature(c.Title, c.Body)
		if meta != nil {
			if _, dismissed := meta.Dismissed[sig]; dismissed {
				out.Skipped++
				continue
			}
		}

		candSpace := space
		if c.Space != "" {
			candSpace = NormalizeSpace(c.Space)
		}
		kind := NormalizeKind(c.Kind)
		if kind == KindProfile || kind == KindPreference || kind == KindRule {
			if c.Space == "" {
				candSpace = GlobalSpace
			}
		}
		imp := c.Importance
		if imp <= 0 || imp > 1 {
			imp = 0.6
		}

		saveIn := SaveInput{
			Title:        strings.TrimSpace(c.Title),
			Body:         strings.TrimSpace(c.Body),
			Space:        candSpace,
			Kind:         kind,
			Tags:         CleanTags(c.Tags),
			Importance:   imp,
			Origin:       OriginDistilled,
			Sensitivity:  sens,
			SourceThread: in.SessionRef,
			SourceQuote:  strings.TrimSpace(c.SourceQuote),
		}

		// Find exact target (following intra-session evolutions) or high-overlap existing memory.
		var match *Memory
		if c.TargetID != "" {
			targetID := c.TargetID
			for steps := 0; steps < len(evolvedTo); steps++ {
				next, ok := evolvedTo[targetID]
				if !ok {
					break
				}
				targetID = next.ID
			}
			match = existingByID[targetID]
		}
		candWords := WordSet(saveIn.Title + " " + saveIn.Body)
		bestSim := 0.0
		if match == nil {
			for _, ex := range existingList {
				if ex.Space != candSpace && ex.Space != GlobalSpace {
					continue
				}
				sim := Jaccard(candWords, WordSet(ex.Title+" "+ex.Body))
				if sim > bestSim {
					bestSim = sim
					if sim >= 0.45 {
						match = ex
					}
				}
			}
		} else {
			bestSim = Jaccard(candWords, WordSet(match.Title+" "+match.Body))
		}

		exactDup := match != nil && textSignature(saveIn.Title, saveIn.Body) == textSignature(match.Title, match.Body)
		highWeight := match != nil && (match.Fixed || match.Importance >= conflictImportanceFloor)

		// Decision 1: Exact duplicate, or near-identical duplicate of a mutable low-weight memory -> SKIP (reinforce).
		// Non-identical overlaps with user-fixed or high-importance memories must NOT be silently dropped,
		// so a 1-word contradiction ("always" -> "never") still reaches the conflict inbox.
		if exactDup || (match != nil && !highWeight && bestSim >= 0.80 && act != "EVOLVE") {
			// A duplicate extraction is not a retrieval or an adoption.
			out.Skipped++
			continue
		}

		// Decision 2: Conflict with user-fixed or high-importance memory -> CONFLICT (Inbox).
		if highWeight {
			reason := c.Reason
			if reason == "" {
				reason = fmt.Sprintf("Overlaps high-weight/fixed memory %s (similarity %.0f%%)", match.ID, bestSim*100)
			}
			_, queued, err := EnqueueConflict(saveIn, match, reason)
			if err != nil {
				out.Errors++
				out.LastError = err.Error()
			} else if queued {
				out.Conflicts++
			} else {
				out.Skipped++
			}
			continue
		}

		// Decision 3: Clear evolution of non-fixed memory -> EVOLVE.
		if match != nil && (act == "EVOLVE" || bestSim >= 0.50) {
			if newMem, _, err := Evolve(match.ID, saveIn, c.Reason); err != nil {
				out.Errors++
				out.LastError = err.Error()
			} else {
				out.Evolved++
				oldID := match.ID
				delete(existingByID, oldID)
				existingList = slices.DeleteFunc(existingList, func(m *Memory) bool { return m.ID == oldID })
				if newMem != nil {
					cp := *newMem
					existingByID[cp.ID] = &cp
					existingList = append(existingList, &cp)
					evolvedTo[oldID] = &cp
				}
			}
			continue
		}

		// Decision 4: Net new low-risk memory -> ADD silently.
		if newMem, _, err := Save(saveIn); err != nil {
			out.Errors++
			out.LastError = err.Error()
		} else {
			out.Added++
			if newMem != nil {
				cp := *newMem
				existingByID[cp.ID] = &cp
				existingList = append(existingList, &cp)
			}
		}
	}

	// Mark session cursor when no fatal error occurred.
	if out.Errors == 0 && in.SessionRef != "" {
		cursorsMu.Lock()
		if st, err := loadCursorsUnlocked(); err == nil {
			st.Marks[in.SessionRef] = in.Modified.Unix()
			_ = saveCursorsUnlocked(st)
		}
		cursorsMu.Unlock()
	}
	out.Finished = time.Now().UTC()
	return out, nil
}

// StartDistillBatch atomically claims the batch distillation lock, initializes
// progress and cancellation state derived from parent, launches distillation in
// a background goroutine, and immediately returns (true, len(inputs)).
// Returns (false, 0) when inputs is empty or a batch is already running.
func StartDistillBatch(
	parent context.Context,
	inputs []DistillSessionInput,
	modelOrGroup string,
	effort string,
	complete contextops.SideJobComplete,
	gate contextops.PrivacyGate,
) (started bool, queued int) {
	if len(inputs) == 0 {
		return false, 0
	}
	if !distillBusy.CompareAndSwap(false, true) {
		return false, 0
	}
	if parent == nil {
		parent = context.Background()
	}
	runCtx, cancel := context.WithCancel(parent)
	distillDone.Store(0)
	distillTotal.Store(int64(len(inputs)))
	distillRunMu.Lock()
	distillStop = cancel
	distillRunMu.Unlock()

	batch := slices.Clone(inputs)
	go func() {
		runDistillBatchClaimed(runCtx, cancel, batch, modelOrGroup, effort, complete, gate)
	}()
	return true, len(batch)
}

// DistillBatch runs sequential distillation across a list of sessions with
// progress tracking and Stop() support.
func DistillBatch(
	ctx context.Context,
	inputs []DistillSessionInput,
	modelOrGroup string,
	effort string,
	complete contextops.SideJobComplete,
	gate contextops.PrivacyGate,
) (DistillOutcome, error) {
	if !distillBusy.CompareAndSwap(false, true) {
		return DistillOutcome{}, errors.New("distillation is already running")
	}
	if ctx == nil {
		ctx = context.Background()
	}
	runCtx, cancel := context.WithCancel(ctx)
	distillDone.Store(0)
	distillTotal.Store(int64(len(inputs)))
	distillRunMu.Lock()
	distillStop = cancel
	distillRunMu.Unlock()

	return runDistillBatchClaimed(runCtx, cancel, inputs, modelOrGroup, effort, complete, gate), nil
}

func runDistillBatchClaimed(
	runCtx context.Context,
	cancel context.CancelFunc,
	inputs []DistillSessionInput,
	modelOrGroup string,
	effort string,
	complete contextops.SideJobComplete,
	gate contextops.PrivacyGate,
) DistillOutcome {
	defer func() {
		cancel()
		distillRunMu.Lock()
		distillStop = nil
		distillRunMu.Unlock()
		distillBusy.Store(false)
	}()

	var total DistillOutcome
	for _, in := range inputs {
		if runCtx.Err() != nil {
			break
		}
		one, err := DistillSession(runCtx, in, modelOrGroup, effort, complete, gate)
		total.Scanned += one.Scanned
		total.Added += one.Added
		total.Evolved += one.Evolved
		total.Conflicts += one.Conflicts
		total.Skipped += one.Skipped
		total.Errors += one.Errors
		if err != nil {
			total.LastError = err.Error()
		}
		distillDone.Add(1)
	}
	total.Finished = time.Now().UTC()

	cursorsMu.Lock()
	if st, err := loadCursorsUnlocked(); err == nil {
		cp := total
		st.LastRun = &cp
		_ = saveCursorsUnlocked(st)
	}
	cursorsMu.Unlock()
	return total
}
