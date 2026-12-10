package sessions

import (
	"os"
	"path/filepath"
	"slices"
	"testing"
	"time"
)

// #8355: an ACP server started without a data-folder override keeps its
// calls under antigravity-acp, beside the CLI's antigravity-cli folder.
func TestAgyCallsInDefaultFolders(t *testing.T) {
	for _, folder := range []string{"antigravity-cli", "antigravity-acp"} {
		t.Run(folder, func(t *testing.T) {
			claude, _ := setup(t)
			home := filepath.Join(filepath.Dir(claude), "home")
			p := filepath.Join(home, ".gemini", folder, "brain", "f8dd5efd-4ce8-499e-8359-ac13b3b2dd03", ".system_generated", "logs", "transcript_full.jsonl")
			if err := os.MkdirAll(filepath.Dir(p), 0o755); err != nil {
				t.Fatal(err)
			}
			line := `{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-08T06:00:00Z","input_tokens":1034,"cache_read_tokens":200,"output_tokens":56,"content":"ok"}` + "\n"
			if err := os.WriteFile(p, []byte(line), 0o644); err != nil {
				t.Fatal(err)
			}

			var got []Call
			for _, call := range Calls(time.Time{}) {
				if call.Agent == "agy" {
					got = append(got, call)
				}
			}
			if len(got) != 1 {
				t.Errorf("want one model call from %s, got %d: %+v", folder, len(got), got)
			} else {
				want := Tokens{Input: 1034, CacheRead: 200, Output: 56}
				if g := got[0]; g.Session != "f8dd5efd-4ce8-499e-8359-ac13b3b2dd03" || g.Tokens != want {
					t.Errorf("call %s %+v, want f8dd5efd-… %+v", g.Session, g.Tokens, want)
				}
			}
			if found := Found(); !slices.Contains(found, "agy") {
				t.Errorf("Found() = %v, want agy for %s", found, folder)
			}
		})
	}
}
