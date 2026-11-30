package usage

import (
	"testing"
	"time"

	"github.com/yetone/magpie/internal/sessions"
)

func TestAgyLogRecordServedModel(t *testing.T) {
	now := time.Now().UTC().Truncate(time.Second)

	// With gen_metadata served model (family name for an effort variant): not swapped.
	r := logRecord(sessions.Call{
		Time:      now,
		Agent:     "agy",
		Session:   "s1",
		Requested: "gemini-4-neon-high",
		Model:     "gemini-4-neon",
		Tokens:    sessions.Tokens{Input: 100, Output: 50},
	})
	if r.Model != "gemini-4-neon-high" || r.Requested != "gemini-4-neon-high" || r.Served != "gemini-4-neon" {
		t.Fatalf("with served: model=%q req=%q served=%q", r.Model, r.Requested, r.Served)
	}
	if Swapped(r.Model, r.Served) {
		t.Fatalf("effort family reply %q for %q should not be marked swapped", r.Served, r.Model)
	}

	// With gen_metadata served model that is actually a different model: swapped.
	sw := logRecord(sessions.Call{
		Time:      now,
		Agent:     "agy",
		Session:   "s1",
		Requested: "gemini-4-neon-high",
		Model:     "gemini-2.5-flash",
		Tokens:    sessions.Tokens{Input: 100, Output: 50},
	})
	if sw.Served != "gemini-2.5-flash" || !Swapped(sw.Model, sw.Served) {
		t.Fatalf("different served model should be flagged swapped: model=%q served=%q", sw.Model, sw.Served)
	}

	// Transcript-only (no gen_metadata served model): Served stays empty.
	only := logRecord(sessions.Call{
		Time:    now,
		Agent:   "agy",
		Session: "s2",
		Model:   "gemini-4-neon-high",
		Tokens:  sessions.Tokens{Input: 100, Output: 50},
	})
	if only.Model != "gemini-4-neon-high" || only.Requested != "gemini-4-neon-high" || only.Served != "" {
		t.Fatalf("transcript-only: model=%q req=%q served=%q", only.Model, only.Requested, only.Served)
	}
}
