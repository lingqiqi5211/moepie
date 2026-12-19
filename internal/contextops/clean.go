package contextops

import (
	"errors"
	"fmt"
	"slices"
	"sort"
	"strings"
	"sync"
	"time"

	"github.com/yetone/magpie/internal/library"
	"github.com/yetone/magpie/internal/sessions"
)

var undoCleanMu sync.Mutex

const activeSessionGuard = 5 * time.Minute

// CleanItem describes one candidate cleanup action shown in the dry-run preview.
type CleanItem struct {
	ID           string        `json:"id"`
	AssetKind    string        `json:"assetKind"` // session | memory | skill | instruction | tool
	Risk         string        `json:"risk"`      // low | medium | high
	Action       string        `json:"action"`    // trash_session | archive_memory | remove_skill | detach_gone_skill | disable_server | advisory
	Title        string        `json:"title"`
	Reason       string        `json:"reason"`
	Target       string        `json:"target"`
	Agent        string        `json:"agent,omitempty"`
	Protected    bool          `json:"protected,omitempty"`
	ProtectedWhy string        `json:"protectedWhy,omitempty"`
	CanAutoApply bool          `json:"canAutoApply"`
	CanUndo      bool          `json:"canUndo"`
	Findings     []ScanFinding `json:"findings,omitempty"`
	RemoveAgents []string      `json:"removeAgents,omitempty"`
}

// CleanPreview is the read-only dry-run audit across all four asset classes and tools.
type CleanPreview struct {
	GeneratedAt time.Time      `json:"generatedAt"`
	Items       []CleanItem    `json:"items"`
	Findings    []ScanFinding  `json:"findings"`
	Counts      map[string]int `json:"counts"`
}

// CleanInput collects current state snapshots for dry-run cleanup scanning.
type CleanInput struct {
	Now          time.Time
	Config       Config
	Sessions     []sessions.Session
	Memories     []MemoryBrief
	Library      *library.View
	Instructions *library.InstructionsView
	SkillDirOf   func(name string) string
}

// CleanExecutor performs reversible cleanup actions (mocked in unit tests).
type CleanExecutor interface {
	TrashSession(agent, id string) (trashKey string, err error)
	RestoreSession(trashKey string) error
	ArchiveMemory(id string) (prevStatus string, err error)
	RestoreMemory(id, prevStatus string) error
	RemoveSkill(name string) error
	GetSkillAgents(name string) ([]string, bool)
	SetSkillAgents(name string, agents []string) error
}

// PreviewClean scans sessions, memories, skills, instructions, and MCP tools
// without mutating any state. Active sessions and user-fixed memories are
// explicitly protected and skipped from auto-cleanup.
func PreviewClean(in CleanInput) CleanPreview {
	now := in.Now
	if now.IsZero() {
		now = time.Now()
	}
	sessDays := in.Config.CleanSessionDays
	if sessDays <= 0 {
		sessDays = 30
	}
	memDays := in.Config.CleanMemoryDays
	if memDays <= 0 {
		memDays = 30
	}
	sessCutoff := now.Add(-time.Duration(sessDays) * 24 * time.Hour)
	memCutoff := now.Add(-time.Duration(memDays) * 24 * time.Hour)

	prev := CleanPreview{
		GeneratedAt: now.UTC(),
		Items:       []CleanItem{},
		Findings:    []ScanFinding{},
		Counts:      map[string]int{},
	}

	// 1. Sessions: empty (0 tokens) or stale past CleanSessionDays, protecting active writes.
	const maxSessionCleanItems = 120
	sessAdded := 0
	for _, s := range in.Sessions {
		if sessAdded >= maxSessionCleanItems {
			break
		}
		if s.ReadOnly || s.ParentSession != "" || !sessions.Deletable(s.Agent) {
			continue
		}
		// Never touch sessions with unknown timestamps or modified within activeSessionGuard.
		if s.Last.IsZero() || now.Sub(s.Last) < activeSessionGuard {
			continue
		}
		totalTok := s.Input + s.Output + s.CacheRead + s.CacheWrite
		isEmpty := totalTok == 0
		isStale := !s.Last.IsZero() && s.Last.Before(sessCutoff)
		if !isEmpty && !isStale {
			continue
		}
		reason := fmt.Sprintf("Inactive for more than %d days (last active %s); moves to reversible trash.", sessDays, s.Last.Format("2006-01-02"))
		risk := "low"
		if isEmpty {
			reason = "Empty 0-token session; safe to move into Moepie session trash."
		} else {
			risk = "medium"
		}
		title := strings.TrimSpace(s.Title)
		if title == "" {
			title = s.ID
		}
		prev.Items = append(prev.Items, CleanItem{
			ID:           "clean:session:" + s.Agent + ":" + s.ID,
			AssetKind:    "session",
			Risk:         risk,
			Action:       "trash_session",
			Title:        fmt.Sprintf("[%s] %s", s.Agent, title),
			Reason:       reason,
			Target:       s.ID,
			Agent:        s.Agent,
			CanAutoApply: true,
			CanUndo:      true,
		})
		sessAdded++
	}

	// 2. Memories: superseded items past CleanMemoryDays eligible for archiving (NEVER touch fixed memories).
	for _, m := range in.Memories {
		if m.Status != "superseded" {
			continue
		}
		if m.Fixed {
			continue
		}
		if m.Updated.IsZero() || m.Updated.After(memCutoff) {
			continue
		}
		prev.Items = append(prev.Items, CleanItem{
			ID:           "clean:memory:" + m.ID,
			AssetKind:    "memory",
			Risk:         "low",
			Action:       "archive_memory",
			Title:        m.Title,
			Reason:       fmt.Sprintf("Superseded non-fixed memory in space \"%s\"; archiving keeps it recoverable under _archive.", m.Space),
			Target:       m.ID,
			CanAutoApply: true,
			CanUndo:      true,
		})
	}

	// 3. Skills & MCP servers: missing/gone skills, uninstalled agent attachments, and static security scan.
	if in.Library != nil {
		goneSet := map[string]bool{}
		for _, a := range in.Library.Agents {
			if a.Gone {
				goneSet[a.ID] = true
			}
		}

		skillDirFn := in.SkillDirOf
		if skillDirFn == nil {
			skillDirFn = library.SkillPath
		}

		for _, sk := range in.Library.Skills {
			if sk.Missing {
				prev.Items = append(prev.Items, CleanItem{
					ID:           "clean:skill:missing:" + sk.Name,
					AssetKind:    "skill",
					Risk:         "low",
					Action:       "remove_skill",
					Title:        fmt.Sprintf("Broken skill \"%s\" (missing on disk)", sk.Name),
					Reason:       "Skill directory is missing on disk (broken link); removing cannot be undone.",
					Target:       sk.Name,
					CanAutoApply: true,
					CanUndo:      false,
				})
				continue
			}
			if sk.Gone != "" {
				why := fmt.Sprintf("Upstream source no longer contains this skill (%s), but local files still exist on disk; review before removing.", sk.Gone)
				if sk.Edited {
					why = fmt.Sprintf("Upstream source no longer contains this skill (%s), and local edits exist on disk; review carefully before removing.", sk.Gone)
				}
				prev.Items = append(prev.Items, CleanItem{
					ID:           "clean:skill:gone:" + sk.Name,
					AssetKind:    "skill",
					Risk:         "medium",
					Action:       "advisory",
					Title:        fmt.Sprintf("Upstream-removed skill \"%s\"", sk.Name),
					Reason:       why,
					Target:       sk.Name,
					CanAutoApply: false,
					CanUndo:      false,
				})
			}

			var goneAgents []string
			for _, aid := range sk.Agents {
				if goneSet[aid] {
					goneAgents = append(goneAgents, aid)
				}
			}
			if len(goneAgents) > 0 {
				prev.Items = append(prev.Items, CleanItem{
					ID:           "clean:skill:gone-agent:" + sk.Name,
					AssetKind:    "skill",
					Risk:         "low",
					Action:       "detach_gone_skill",
					Title:        fmt.Sprintf("Detach skill \"%s\" from uninstalled agent(s)", sk.Name),
					Reason:       fmt.Sprintf("Still assigned to uninstalled agent(s): %s.", strings.Join(goneAgents, ", ")),
					Target:       sk.Name,
					RemoveAgents: goneAgents,
					CanAutoApply: true,
					CanUndo:      true,
				})
			}

			// Static security scan on skill folder.
			if dir := skillDirFn(sk.Name); dir != "" {
				findings := ScanSkillDir(sk.Name, dir)
				if len(findings) > 0 {
					prev.Findings = append(prev.Findings, findings...)
					prev.Items = append(prev.Items, CleanItem{
						ID:           "clean:skill:scan:" + sk.Name,
						AssetKind:    "skill",
						Risk:         highestSeverity(findings),
						Action:       "advisory",
						Title:        fmt.Sprintf("Security review needed for skill \"%s\" (%d finding(s))", sk.Name, len(findings)),
						Reason:       findings[0].Message,
						Target:       sk.Name,
						CanAutoApply: false,
						CanUndo:      false,
						Findings:     findings,
					})
				}
			}
		}

		for _, srv := range in.Library.Servers {
			findings := ScanMCPServer(srv)
			if len(findings) > 0 {
				prev.Findings = append(prev.Findings, findings...)
				prev.Items = append(prev.Items, CleanItem{
					ID:           "clean:mcp:scan:" + srv.Name,
					AssetKind:    "tool",
					Risk:         highestSeverity(findings),
					Action:       "advisory",
					Title:        fmt.Sprintf("Security review needed for MCP server \"%s\" (%d finding(s))", srv.Name, len(findings)),
					Reason:       findings[0].Message,
					Target:       srv.Name,
					CanAutoApply: false,
					CanUndo:      false,
					Findings:     findings,
				})
			}
		}
	}

	// 4. Instructions: empty shared sets or drifted agent instruction files.
	if in.Instructions != nil {
		for _, s := range in.Instructions.Sets {
			if strings.TrimSpace(s.Text) == "" && !s.Active {
				prev.Items = append(prev.Items, CleanItem{
					ID:           "clean:instruction:empty:" + s.ID,
					AssetKind:    "instruction",
					Risk:         "low",
					Action:       "advisory",
					Title:        fmt.Sprintf("Empty inactive instruction set \"%s\"", s.Name),
					Reason:       "Contains no rules and is not active; can be removed in Library › Instructions.",
					Target:       s.ID,
					CanAutoApply: false,
				})
			}
		}
		for _, a := range in.Instructions.Agents {
			if a.Edited {
				prev.Items = append(prev.Items, CleanItem{
					ID:           "clean:instruction:drift:" + a.Agent,
					AssetKind:    "instruction",
					Risk:         "medium",
					Action:       "advisory",
					Title:        fmt.Sprintf("Drifted instruction file for %s", a.Name),
					Reason:       fmt.Sprintf("%s was modified outside Library sync; review diff to avoid conflicting rules.", a.Path),
					Target:       a.Path,
					Agent:        a.Agent,
					CanAutoApply: false,
				})
			}
		}
	}

	riskRank := map[string]int{"high": 3, "medium": 2, "low": 1}
	sort.Slice(prev.Items, func(i, j int) bool {
		if riskRank[prev.Items[i].Risk] != riskRank[prev.Items[j].Risk] {
			return riskRank[prev.Items[i].Risk] > riskRank[prev.Items[j].Risk]
		}
		if prev.Items[i].AssetKind != prev.Items[j].AssetKind {
			return prev.Items[i].AssetKind < prev.Items[j].AssetKind
		}
		return prev.Items[i].ID < prev.Items[j].ID
	})
	for _, it := range prev.Items {
		prev.Counts[it.AssetKind]++
	}
	return prev
}

func cleanUndoTitle(undoable, nonUndoable int, partial bool) string {
	var base string
	switch {
	case undoable > 0 && nonUndoable > 0:
		base = fmt.Sprintf("Cleaned %d reversible item(s) (+%d irreversible)", undoable, nonUndoable)
	case undoable > 0:
		base = fmt.Sprintf("Cleaned %d item(s)", undoable)
	default:
		base = fmt.Sprintf("Cleaned %d irreversible item(s)", nonUndoable)
	}
	if partial {
		return base + " (partial)"
	}
	return base
}

// ApplyClean executes only selected auto-applicable cleanup items and logs
// reversible steps for one-click Undo.
func ApplyClean(ids []string, items []CleanItem, exec CleanExecutor) (UndoRecord, error) {
	if len(ids) == 0 {
		return UndoRecord{}, errors.New("no cleanup items selected")
	}
	if exec == nil {
		return UndoRecord{}, errors.New("cleanup executor is required")
	}
	byID := map[string]CleanItem{}
	for _, it := range items {
		byID[it.ID] = it
	}

	var steps []UndoStep
	nonUndoable := 0
	failBatch := func(err error) (UndoRecord, error) {
		if len(steps) > 0 {
			rec, undoErr := RecordUndo(UndoRecord{
				Scope: "clean",
				Title: cleanUndoTitle(len(steps), nonUndoable, true),
				Steps: steps,
			})
			return rec, errors.Join(err, undoErr)
		}
		return UndoRecord{}, err
	}
	seenIDs := map[string]bool{}
	for _, id := range ids {
		if seenIDs[id] {
			continue
		}
		seenIDs[id] = true
		it, ok := byID[id]
		if !ok {
			return failBatch(fmt.Errorf("cleanup item %q not found", id))
		}
		if !it.CanAutoApply {
			return failBatch(fmt.Errorf("cleanup item %q is advisory only", id))
		}
		switch it.Action {
		case "trash_session":
			key, err := exec.TrashSession(it.Agent, it.Target)
			if err != nil {
				return failBatch(err)
			}
			steps = append(steps, UndoStep{
				Kind:     "session_trash",
				Target:   it.Agent + ":" + it.Target,
				TrashKey: key,
				Summary:  it.Title,
			})
		case "archive_memory":
			prevStatus, err := exec.ArchiveMemory(it.Target)
			if err != nil {
				return failBatch(err)
			}
			steps = append(steps, UndoStep{
				Kind:       "memory_status",
				Target:     it.Target,
				PrevStatus: prevStatus,
				Summary:    it.Title,
			})
		case "remove_skill":
			if err := exec.RemoveSkill(it.Target); err != nil {
				return failBatch(err)
			}
			nonUndoable++
		case "detach_gone_skill":
			cur, ok := exec.GetSkillAgents(it.Target)
			if !ok {
				continue
			}
			next := make([]string, 0, len(cur))
			for _, a := range cur {
				if !slices.Contains(it.RemoveAgents, a) {
					next = append(next, a)
				}
			}
			if err := exec.SetSkillAgents(it.Target, next); err != nil {
				return failBatch(err)
			}
			steps = append(steps, UndoStep{
				Kind:     "skill_agents",
				Target:   it.Target,
				PrevList: cur,
				NewList:  next,
				Summary:  it.Title,
			})
		default:
			return failBatch(fmt.Errorf("unsupported cleanup action %q", it.Action))
		}
	}

	if len(steps) == 0 {
		return UndoRecord{Scope: "clean", Title: cleanUndoTitle(0, nonUndoable, false)}, nil
	}
	return RecordUndo(UndoRecord{
		Scope: "clean",
		Title: cleanUndoTitle(len(steps), nonUndoable, false),
		Steps: steps,
	})
}

// UndoClean reverts reversible steps from a recorded cleanup run.
func UndoClean(undoID string, exec CleanExecutor) (UndoRecord, error) {
	undoCleanMu.Lock()
	defer undoCleanMu.Unlock()

	if exec == nil {
		return UndoRecord{}, errors.New("cleanup executor is required")
	}
	rec, err := FindUndo(undoID, "clean")
	if err != nil {
		return UndoRecord{}, err
	}
	if rec.Undone {
		return rec, errors.New("that cleanup was already undone")
	}
	for i := len(rec.Steps) - 1; i >= 0; i-- {
		st := rec.Steps[i]
		if st.Undone {
			continue
		}
		switch st.Kind {
		case "session_trash":
			if st.TrashKey != "" {
				if err := exec.RestoreSession(st.TrashKey); err != nil {
					return rec, err
				}
			}
		case "memory_status":
			if err := exec.RestoreMemory(st.Target, st.PrevStatus); err != nil {
				return rec, err
			}
		case "skill_agents":
			// Diff PrevList vs NewList so manual user agent edits made after clean stay intact.
			cur, ok := exec.GetSkillAgents(st.Target)
			if ok {
				restored := slices.Clone(cur)
				for _, prevAg := range st.PrevList {
					if !slices.Contains(st.NewList, prevAg) && !slices.Contains(restored, prevAg) {
						restored = append(restored, prevAg)
					}
				}
				sort.Strings(restored)
				if err := exec.SetSkillAgents(st.Target, restored); err != nil {
					return rec, err
				}
			}
		}
		rec.Steps[i].Undone = true
		if err := UpdateUndo(rec); err != nil {
			return rec, err
		}
	}
	if err := MarkUndone(rec.ID); err != nil {
		return rec, err
	}
	rec.Undone = true
	return rec, nil
}

func highestSeverity(fs []ScanFinding) string {
	best := "low"
	for _, f := range fs {
		if f.Severity == "high" {
			return "high"
		}
		if f.Severity == "medium" {
			best = "medium"
		}
	}
	return best
}
