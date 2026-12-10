package sessions

import (
	"context"
	"os"
	"path/filepath"
	"slices"
	"strconv"
	"testing"
	"time"

	"github.com/yetone/magpie/internal/proc"
	"github.com/yetone/magpie/internal/settings"
)

func TestParseAgyProcArgs(t *testing.T) {
	home := filepath.Join(t.TempDir(), "home")
	gemini := filepath.Join(home, ".gemini")
	relWant := filepath.Clean(filepath.Join(gemini, "..", "AppData", "Roaming", "launcher", "slots", "abc123"))

	cases := []struct {
		name string
		cmd  string
		env  string
		want string
	}{
		{
			name: "relative app-data-dir resolved against gemini-dir",
			cmd:  `C:\Users\me\AppData\Local\agy\bin\agy.exe acp --dangerously-skip-permissions --gemini-dir "` + gemini + `" --app-data-dir ` + filepath.Join("..", "AppData", "Roaming", "launcher", "slots", "abc123"),
			want: relWant,
		},
		{
			name: "equals syntax absolute path",
			cmd:  `/usr/local/bin/agy --app-data-dir="` + filepath.Join(home, "custom slot", "s1") + `"`,
			want: filepath.Join(home, "custom slot", "s1"),
		},
		{
			name: "gemini-dir alone targets antigravity-cli subdir",
			cmd:  `agy --gemini-dir "` + filepath.Join(home, "alt-gemini") + `"`,
			want: filepath.Join(home, "alt-gemini", "antigravity-cli"),
		},
		{
			name: "non-agy shell command mentioning flag is ignored",
			cmd:  `pwsh.exe -Command "echo --app-data-dir /tmp/fake"`,
			want: "",
		},
		{
			name: "agy with no custom flags returns empty",
			cmd:  `agy acp --dangerously-skip-permissions`,
			want: "",
		},
		{
			name: "windows path with apostrophe stays intact",
			cmd:  `C:\Users\O'Brien\AppData\Local\agy\bin\agy.exe --app-data-dir "C:\Users\O'Brien\slots\s1"`,
			want: filepath.Clean(`C:\Users\O'Brien\slots\s1`),
		},
		{
			name: "windows trailing backslash before closing quote",
			cmd:  `agy.exe --gemini-dir "C:\Users\me\.gemini\\" --app-data-dir "C:\slots\s2\\"`,
			want: filepath.Clean(`C:\slots\s2\`),
		},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			got := parseAgyProcArgs(tc.cmd, home, tc.env)
			if got != tc.want {
				t.Fatalf("parseAgyProcArgs() = %q, want %q", got, tc.want)
			}
		})
	}
}

func writeAgyConv(t *testing.T, baseDir, convID, model string, in, out int) {
	t.Helper()
	if err := os.MkdirAll(filepath.Join(baseDir, "conversations"), 0o755); err != nil {
		t.Fatal(err)
	}
	p := filepath.Join(baseDir, "brain", convID, ".system_generated", "logs", "transcript_full.jsonl")
	if err := os.MkdirAll(filepath.Dir(p), 0o755); err != nil {
		t.Fatal(err)
	}
	line := `{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-08T10:00:00Z","model":"` + model + `","input_tokens":` + strconv.Itoa(in) + `,"cache_read_tokens":500,"output_tokens":` + strconv.Itoa(out) + `,"content":"ok"}` + "\n"
	if err := os.WriteFile(p, []byte(line), 0o644); err != nil {
		t.Fatal(err)
	}
}

func TestAgyProcDiscoverySiblingsAndPersistence(t *testing.T) {
	claude, _ := setup(t)
	home := filepath.Dir(claude)
	if err := os.MkdirAll(filepath.Join(home, "home"), 0o755); err != nil {
		t.Fatal(err)
	}
	userHome := filepath.Join(home, "home")
	defDir := filepath.Join(userHome, ".gemini", "antigravity-cli")
	slotRoot := filepath.Join(userHome, "launcher-slots")
	slotLive := filepath.Join(slotRoot, "slot-live")
	slotSibling := filepath.Join(slotRoot, "slot-exited")
	unrelated := filepath.Join(slotRoot, "notes")

	writeAgyConv(t, defDir, "conv-def", "gemini-4-neon-xhigh", 1000, 100)
	writeAgyConv(t, slotLive, "conv-live", "gemini-4-carbon-high", 2000, 200)
	writeAgyConv(t, slotSibling, "conv-sibling", "gemini-4-carbon-high", 3000, 300)
	if err := os.MkdirAll(unrelated, 0o755); err != nil {
		t.Fatal(err)
	}

	orig := agyProcList
	t.Cleanup(func() { agyProcList = orig; Reset() })

	relArg, err := filepath.Rel(filepath.Join(userHome, ".gemini"), slotLive)
	if err != nil {
		t.Fatal(err)
	}
	agyProcList = func(context.Context) ([]proc.Process, error) {
		return []proc.Process{
			{PID: 1001, Args: `agy.exe acp --gemini-dir "` + filepath.Join(userHome, ".gemini") + `" --app-data-dir "` + relArg + `"`},
			{PID: 1002, Args: `pwsh.exe -Command "echo --app-data-dir ` + unrelated + `"`},
		}, nil
	}
	Reset()

	gotModels := func() []string {
		var ms []string
		for _, c := range Calls(time.Time{}) {
			if c.Agent == "agy" {
				ms = append(ms, c.Session+":"+c.Model)
			}
		}
		slices.Sort(ms)
		return ms
	}
	want := []string{
		"conv-def:gemini-4-neon-xhigh",
		"conv-live:gemini-4-carbon-high",
		"conv-sibling:gemini-4-carbon-high",
	}
	if got := gotModels(); !slices.Equal(got, want) {
		t.Fatalf("live discovery calls = %v, want %v", got, want)
	}

	// Verify persistence: even after agy processes exit and cache resets,
	// agy-dirs.json keeps both live and sibling slots readable.
	if _, err := os.Stat(filepath.Join(settings.Dir(), agyDirsCacheFile)); err != nil {
		t.Fatalf("expected %s persisted: %v", agyDirsCacheFile, err)
	}
	agyProcList = func(context.Context) ([]proc.Process, error) { return nil, nil }
	Reset()
	if got := gotModels(); !slices.Equal(got, want) {
		t.Fatalf("after process exit calls = %v, want %v", got, want)
	}
}

func TestExtraSessionDirsParentGlobAndPreserved(t *testing.T) {
	claude, _ := setup(t)
	root := filepath.Dir(claude)
	customParent := filepath.Join(root, "extra-parent")
	slotA := filepath.Join(customParent, "s1")
	slotB := filepath.Join(root, "glob-base", "g1")
	extraClaude := filepath.Join(root, "my-claude-alt")

	writeAgyConv(t, slotA, "conv-parent", "gemini-4-carbon-high", 1500, 150)
	writeAgyConv(t, slotB, "conv-glob", "gemini-4-neon-high", 1600, 160)
	if err := os.MkdirAll(filepath.Join(extraClaude, "projects"), 0o755); err != nil {
		t.Fatal(err)
	}

	t.Setenv("TEST_EXTRA_ROOT", root)
	all := true
	if err := SetReads(&all, nil); err != nil {
		t.Fatal(err)
	}
	if err := SetExtraDirs(map[string][]string{
		"agy":    {customParent, filepath.Join("%TEST_EXTRA_ROOT%", "glob-base", "*")},
		"claude": {extraClaude},
	}); err != nil {
		t.Fatal(err)
	}

	var sessionsFound []string
	for _, c := range Calls(time.Time{}) {
		if c.Agent == "agy" {
			sessionsFound = append(sessionsFound, c.Session)
		}
	}
	slices.Sort(sessionsFound)
	if !slices.Equal(sessionsFound, []string{"conv-glob", "conv-parent"}) {
		t.Fatalf("extra agy sessions = %v, want [conv-glob conv-parent]", sessionsFound)
	}
	if !slices.ContainsFunc(ClaudeDirs(), func(d string) bool { return pathKey(d) == pathKey(extraClaude) }) {
		t.Fatalf("ClaudeDirs() = %v, missing %s", ClaudeDirs(), extraClaude)
	}

	// Changing agent toggles must preserve ExtraDirs.
	if err := SetReads(nil, map[string]bool{"codex": false}); err != nil {
		t.Fatal(err)
	}
	if got := settings.Load().SessionReads.ExtraDirs["agy"]; len(got) != 2 {
		t.Fatalf("ExtraDirs lost after SetReads: %+v", got)
	}
}
