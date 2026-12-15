// Package contextops orchestrates cross-asset context governance for Moepie:
// reviewing window usage across sessions, instructions, skills, memory, and
// harness tools; organizing promotions; tuning fixed prompt overhead and
// optional harness tool adjustments; and running safe dry-run cleanups.
package contextops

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
	"time"

	"github.com/google/uuid"
	"github.com/yetone/magpie/internal/appdir"
	"github.com/yetone/magpie/internal/edit"
	"github.com/yetone/magpie/internal/filelock"
	"github.com/yetone/magpie/internal/redact"
)

// ConfigDir is where durable Context Hub configuration, conflict queues,
// cursors and undo logs live. Overridden in tests.
var ConfigDir = func() string { return appdir.Join(appdir.Config(), "contextops") }

// CacheDir is where reconstructible derived caches (such as index.sqlite) live.
// Overridden in tests.
var CacheDir = func() string { return appdir.Join(appdir.Cache(), "contextops") }

var stateMu = filelock.Mutex{
	Path: func() string { return filepath.Join(ConfigDir(), "contextops.lock") },
}

// Sensitivity classifies how a context asset may leave the local machine.
type Sensitivity string

const (
	SensitivityNormal    Sensitivity = "normal"
	SensitivityMasked    Sensitivity = "masked"
	SensitivityLocalOnly Sensitivity = "local-only"
)

// ErrLocalOnlyBlocked is returned when a local-only payload is about to be sent
// to a remote model or remote sync endpoint.
var ErrLocalOnlyBlocked = errors.New("local-only content cannot be sent to a remote target")

// PrivacyGate guards text before it reaches a background model (distill, dream,
// review export) or remote sync. Phase 1 uses DefaultPrivacyGate (gateway
// masking + redact.Scrub + local-only refusal); Phase 2 swaps in reversible
// masking/PII integration without changing callers.
type PrivacyGate interface {
	Sanitize(ctx context.Context, text string, level Sensitivity, remote bool) (clean string, restore func(string) string, err error)
}

// DefaultPrivacyGate scrubs obvious credentials/secrets and blocks remote
// transmission of local-only content.
type DefaultPrivacyGate struct{}

func (DefaultPrivacyGate) Sanitize(_ context.Context, text string, level Sensitivity, remote bool) (string, func(string) string, error) {
	if level == SensitivityLocalOnly && remote {
		return "", nil, ErrLocalOnlyBlocked
	}
	var clean string
	if level == SensitivityMasked {
		clean = redact.Preview(text, redact.Options{Secrets: true, Personal: true})
	} else {
		clean = redact.Scrub(text)
	}
	return clean, func(s string) string { return s }, nil
}

// SideJobComplete executes a background completion through Moepie's local
// gateway using either a model ID or a routing group ID.
type SideJobComplete func(ctx context.Context, targetModelOrGroup, effort, system, user string) (string, error)

// ContextSignal is a structured per-agent context health snapshot produced by
// Review and Tune, reusable by routing policies in the next phase.
type ContextSignal struct {
	Agent          string             `json:"agent"`
	Requests       int                `json:"requests"`
	Sessions       int                `json:"sessions"`
	Score          int                `json:"score"`
	Window         int                `json:"window"`
	WindowPeakP90  int                `json:"windowPeakP90"`
	BaselineTokens int                `json:"baselineTokens"`
	BaselineShare  float64            `json:"baselineShare"`
	CacheHitRate   float64            `json:"cacheHitRate"`
	CompactPerSess float64            `json:"compactPerSess"`
	ErrorRate      float64            `json:"errorRate"`
	ResultsShare   float64            `json:"resultsShare"`
	ToolErrorRates map[string]float64 `json:"toolErrorRates,omitempty"`
	HeavyTools     []string           `json:"heavyTools,omitempty"`
}

// Config holds user-facing Context Hub preferences in config.json.
type Config struct {
	// MemoryDir optionally mounts an external Markdown memory directory.
	// Empty uses Moepie's default appdir.Config()/memory.
	MemoryDir string `json:"memoryDir,omitempty"`

	DistillOn     bool   `json:"distillOn"`
	DistillModel  string `json:"distillModel,omitempty"`
	DistillEffort string `json:"distillEffort,omitempty"`
	DistillDays   int    `json:"distillDays,omitempty"`

	DreamOn bool `json:"dreamOn"`

	// ToolTuneOn toggles optional harness tool adjustment recommendations.
	ToolTuneOn bool `json:"toolTuneOn"`

	// DigestOn and MCPOn default to false: CLI + on-demand skill is primary.
	DigestOn bool `json:"digestOn"`
	MCPOn    bool `json:"mcpOn"`

	// CleanSessionDays is the inactivity age threshold for stale session cleanup.
	CleanSessionDays int `json:"cleanSessionDays,omitempty"`
	// CleanMemoryDays is the age threshold for superseded/unreviewed memory cleanup.
	CleanMemoryDays int `json:"cleanMemoryDays,omitempty"`
}

// DefaultConfig returns sensible out-of-the-box settings with zero personal paths.
func DefaultConfig() Config {
	return Config{
		DistillDays:      7,
		ToolTuneOn:       true,
		CleanSessionDays: 30,
		CleanMemoryDays:  30,
	}
}

func configPath() string { return filepath.Join(ConfigDir(), "config.json") }
func undoPath() string   { return filepath.Join(ConfigDir(), "undo.json") }

// LoadConfig reads contextops/config.json, returning defaults if not yet created.
func LoadConfig() (Config, error) {
	cfg := DefaultConfig()
	b, err := os.ReadFile(configPath())
	if errors.Is(err, fs.ErrNotExist) {
		return cfg, nil
	}
	if err != nil {
		return cfg, fmt.Errorf("read contextops config: %w", err)
	}
	if err := json.Unmarshal(b, &cfg); err != nil {
		return DefaultConfig(), fmt.Errorf("parse contextops config: %w", err)
	}
	if cfg.DistillDays == 0 {
		cfg.DistillDays = 7
	}
	if cfg.CleanSessionDays <= 0 {
		cfg.CleanSessionDays = 30
	}
	if cfg.CleanMemoryDays <= 0 {
		cfg.CleanMemoryDays = 30
	}
	return cfg, nil
}

// SaveConfig atomically persists contextops/config.json under a file lock.
func SaveConfig(cfg Config) error {
	stateMu.Lock()
	defer stateMu.Unlock()

	if cfg.DistillDays == 0 {
		cfg.DistillDays = 7
	}
	if cfg.CleanSessionDays <= 0 {
		cfg.CleanSessionDays = 30
	}
	if cfg.CleanMemoryDays <= 0 {
		cfg.CleanMemoryDays = 30
	}
	cfg.MemoryDir = strings.TrimSpace(cfg.MemoryDir)
	cfg.DistillModel = strings.TrimSpace(cfg.DistillModel)
	cfg.DistillEffort = strings.TrimSpace(cfg.DistillEffort)

	if err := os.MkdirAll(ConfigDir(), 0o700); err != nil {
		return err
	}
	b, err := json.MarshalIndent(cfg, "", "  ")
	if err != nil {
		return err
	}
	b = append(b, '\n')
	return edit.WriteAtomic(configPath(), b)
}

// UndoStep captures one reversible mutation made by Tune, Clean, or Organize.
type UndoStep struct {
	Kind       string   `json:"kind"` // "mcp_tools_off" | "mcp_hub" | "ctxmode" | "rtk" | "skill_agents" | "session_trash" | "memory_status"
	Target     string   `json:"target"`
	PrevBool   bool     `json:"prevBool,omitempty"`
	NewBool    bool     `json:"newBool,omitempty"`
	PrevList   []string `json:"prevList,omitempty"`
	NewList    []string `json:"newList,omitempty"`
	PrevStatus string   `json:"prevStatus,omitempty"`
	PrevTitle  string   `json:"prevTitle,omitempty"`
	PrevBody   string   `json:"prevBody,omitempty"`
	TrashKey   string   `json:"trashKey,omitempty"`
	Summary    string   `json:"summary,omitempty"`
	Undone     bool     `json:"undone,omitempty"`
}

// UndoRecord groups steps applied in a single user action.
type UndoRecord struct {
	ID        string     `json:"id"`
	Scope     string     `json:"scope"` // "tune" | "clean" | "organize"
	CreatedAt time.Time  `json:"createdAt"`
	Title     string     `json:"title"`
	Undone    bool       `json:"undone,omitempty"`
	UndoneAt  time.Time  `json:"undoneAt,omitempty"`
	Steps     []UndoStep `json:"steps"`
}

const maxUndoRecords = 30

func loadUndoUnlocked() ([]UndoRecord, error) {
	b, err := os.ReadFile(undoPath())
	if errors.Is(err, fs.ErrNotExist) {
		return nil, nil
	}
	if err != nil {
		return nil, fmt.Errorf("read undo log: %w", err)
	}
	var out []UndoRecord
	if err := json.Unmarshal(b, &out); err != nil {
		return nil, fmt.Errorf("parse undo log: %w", err)
	}
	return out, nil
}

func saveUndoUnlocked(recs []UndoRecord) error {
	// Cap retention at maxUndoRecords per Scope while preserving chronological order.
	if len(recs) > maxUndoRecords {
		keep := make([]bool, len(recs))
		counts := map[string]int{}
		kept := 0
		for i := len(recs) - 1; i >= 0; i-- {
			sc := recs[i].Scope
			if counts[sc] < maxUndoRecords {
				counts[sc]++
				keep[i] = true
				kept++
			}
		}
		if kept < len(recs) {
			trimmed := make([]UndoRecord, 0, kept)
			for i, r := range recs {
				if keep[i] {
					trimmed = append(trimmed, r)
				}
			}
			recs = trimmed
		}
	}
	if err := os.MkdirAll(ConfigDir(), 0o700); err != nil {
		return err
	}
	b, err := json.MarshalIndent(recs, "", "  ")
	if err != nil {
		return err
	}
	b = append(b, '\n')
	return edit.WriteAtomic(undoPath(), b)
}

// ListUndo returns recent undo records for the requested scope (or all scopes if empty), newest first.
func ListUndo(scope string) ([]UndoRecord, error) {
	stateMu.Lock()
	defer stateMu.Unlock()
	all, err := loadUndoUnlocked()
	if err != nil {
		return nil, err
	}
	var out []UndoRecord
	for i := len(all) - 1; i >= 0; i-- {
		if scope == "" || all[i].Scope == scope {
			out = append(out, all[i])
		}
	}
	return out, nil
}

// RecordUndo appends a new undoable action and returns the saved record with ID populated.
func RecordUndo(rec UndoRecord) (UndoRecord, error) {
	stateMu.Lock()
	defer stateMu.Unlock()
	if rec.ID == "" {
		rec.ID = uuid.NewString()[:12]
	}
	if rec.CreatedAt.IsZero() {
		rec.CreatedAt = time.Now().UTC()
	}
	all, err := loadUndoUnlocked()
	if err != nil {
		return rec, err
	}
	all = append(all, rec)
	if err := saveUndoUnlocked(all); err != nil {
		return rec, err
	}
	return rec, nil
}

// UpdateUndo replaces an existing undo record matching rec.ID in undo.json.
func UpdateUndo(rec UndoRecord) error {
	stateMu.Lock()
	defer stateMu.Unlock()
	all, err := loadUndoUnlocked()
	if err != nil {
		return err
	}
	idx := slices.IndexFunc(all, func(r UndoRecord) bool { return r.ID == rec.ID })
	if idx < 0 {
		return fmt.Errorf("undo record %q not found", rec.ID)
	}
	all[idx] = rec
	return saveUndoUnlocked(all)
}

// MarkUndone marks an undo record as undone so it cannot be replayed twice.
func MarkUndone(id string) error {
	stateMu.Lock()
	defer stateMu.Unlock()
	all, err := loadUndoUnlocked()
	if err != nil {
		return err
	}
	idx := slices.IndexFunc(all, func(r UndoRecord) bool { return r.ID == id })
	if idx < 0 {
		return fmt.Errorf("undo record %q not found", id)
	}
	all[idx].Undone = true
	all[idx].UndoneAt = time.Now().UTC()
	return saveUndoUnlocked(all)
}

// FindUndo retrieves a single undo record by ID, or the latest non-undone record for scope if id == "".
func FindUndo(id, scope string) (UndoRecord, error) {
	stateMu.Lock()
	defer stateMu.Unlock()
	all, err := loadUndoUnlocked()
	if err != nil {
		return UndoRecord{}, err
	}
	for i := len(all) - 1; i >= 0; i-- {
		r := all[i]
		if id != "" {
			if r.ID == id {
				return r, nil
			}
			continue
		}
		if (scope == "" || r.Scope == scope) && !r.Undone {
			return r, nil
		}
	}
	return UndoRecord{}, errors.New("no undoable change found")
}

// EstimateTokens gives a fast, deterministic token approximation matching
// gateway/prompt.go's ASCII/CJK heuristic (~4 ASCII bytes/token, 1 CJK rune/token).
func EstimateTokens(s string) int {
	ascii, other := 0, 0
	for _, r := range s {
		if r < 128 {
			ascii++
		} else {
			other++
		}
	}
	return (ascii+3)/4 + other
}
