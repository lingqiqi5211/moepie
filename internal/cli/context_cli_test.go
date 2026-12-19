package cli

import (
	"encoding/json"
	"flag"
	"io"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/yetone/magpie/internal/contextops"
	"github.com/yetone/magpie/internal/gateway"
	"github.com/yetone/magpie/internal/memgraph"
	"github.com/yetone/magpie/internal/settings"
)

func isolateContextCLI(t *testing.T) string {
	t.Helper()
	tmp := helpHome(t)
	t.Setenv("PATH", filepath.Join(tmp, "empty-bin"))
	oldCfg, oldCache := contextops.ConfigDir, contextops.CacheDir
	oldMemDir, oldMemCache := memgraph.DirOverride, memgraph.CacheDirOverride
	contextops.ConfigDir = func() string { return filepath.Join(tmp, "cfg") }
	contextops.CacheDir = func() string { return filepath.Join(tmp, "cache") }
	memgraph.DirOverride = func() string { return filepath.Join(tmp, "memory") }
	memgraph.CacheDirOverride = func() string { return filepath.Join(tmp, "cache") }
	t.Cleanup(func() {
		contextops.ConfigDir, contextops.CacheDir = oldCfg, oldCache
		memgraph.DirOverride, memgraph.CacheDirOverride = oldMemDir, oldMemCache
	})
	return tmp
}

func TestMemCLIFlow(t *testing.T) {
	isolateContextCLI(t)
	t.Setenv(memgraph.RecallTokenEnv, "")
	_, token, err := memgraph.GrantRecallManagement()
	if err != nil {
		t.Fatal(err)
	}
	t.Setenv(memgraph.RecallAdminTokenEnv, token)
	if err := memCmd([]string{"add", "--body", "unprivileged"}); err == nil {
		t.Fatal("unprivileged mutation")
	}

	if err := memCmd([]string{"manage", "add", "--title", "CLI memory test", "--body", "Verify fast path zero resident CLI.", "--space", "moepie", "--kind", "rule"}); err != nil {
		t.Fatalf("mem add: %v", err)
	}
	// Trailing flags after positional query must be parsed cleanly.
	if err := memCmd([]string{"manage", "search", "fast path", "--with-links", "--json"}); err != nil {
		t.Fatalf("mem search trailing flags: %v", err)
	}
	all, err := memgraph.All()
	if err != nil || len(all) != 1 {
		t.Fatalf("expected 1 saved memory, got %d err=%v", len(all), err)
	}
	// Trailing flags after positional id for evolve & graph & show.
	if err := memCmd([]string{"manage", "evolve", all[0].ID, "--title", "CLI memory test v2", "--body", "Updated fast path rule.", "--note", "cli evolve"}); err != nil {
		t.Fatalf("mem evolve trailing flags: %v", err)
	}
	if err := memCmd([]string{"manage", "graph", all[0].ID, "--depth", "2", "--json"}); err != nil {
		t.Fatalf("mem graph trailing flags: %v", err)
	}
	if err := memCmd([]string{"manage", "show", all[0].ID, "--json"}); err != nil {
		t.Fatalf("mem show trailing flags: %v", err)
	}
	if err := memCmd([]string{"manage", "status", "--json"}); err != nil {
		t.Fatalf("mem status: %v", err)
	}
	if err := memCmd([]string{"manage", "reindex"}); err != nil {
		t.Fatalf("mem reindex: %v", err)
	}
	if err := memCmd([]string{"manage", "inbox"}); err != nil {
		t.Fatalf("mem inbox: %v", err)
	}
}

func TestMemContextRelativeCwd(t *testing.T) {
	tmp := isolateContextCLI(t)
	projDir := filepath.Join(tmp, "proj-alpha")
	subDir := filepath.Join(projDir, "nested")
	if err := os.MkdirAll(subDir, 0o755); err != nil {
		t.Fatal(err)
	}
	data, _ := json.Marshal(map[string]any{"projects": []map[string]string{{"dir": projDir}}})
	if err := os.MkdirAll(settings.Dir(), 0700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(settings.Dir(), "library.json"), data, 0600); err != nil {
		t.Fatal(err)
	}
	grant, token, err := memgraph.GrantRecall("pi", projDir, false)
	if err != nil {
		t.Fatal(err)
	}
	t.Setenv(memgraph.RecallTokenEnv, token)
	if _, _, err := memgraph.Save(memgraph.SaveInput{
		Title:  "Project alpha build note",
		Body:   "Always run targeted unit tests first.",
		Space:  grant.ProjectSpace,
		Kind:   memgraph.KindRule,
		ByUser: true,
	}); err != nil {
		t.Fatal(err)
	}

	origWD, err := os.Getwd()
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = os.Chdir(origWD) })

	if err := os.Chdir(projDir); err != nil {
		t.Fatal(err)
	}
	out, err := printed(t, func() error {
		return memCmd([]string{"context", "--cwd", ".", "--json"})
	})
	if err != nil {
		t.Fatalf("mem context --cwd .: %v", err)
	}
	var payload struct {
		Space string               `json:"space"`
		Hits  []memgraph.SearchHit `json:"hits"`
	}
	if err := json.Unmarshal([]byte(out), &payload); err != nil {
		t.Fatalf("decode context json: %v\n%s", err, out)
	}
	if payload.Space != grant.ProjectSpace {
		t.Fatalf("expected registered project for --cwd ., got %q", payload.Space)
	}
	if len(payload.Hits) == 0 {
		t.Fatalf("expected memory hit for space proj-alpha, got none")
	}

	// Verify --cwd .. from nested subdir also resolves to proj-alpha.
	if err := os.Chdir(subDir); err != nil {
		t.Fatal(err)
	}
	outParent, err := printed(t, func() error {
		return memCmd([]string{"context", "--cwd", "..", "--json"})
	})
	if err != nil {
		t.Fatalf("mem context --cwd ..: %v", err)
	}
	payload = struct {
		Space string               `json:"space"`
		Hits  []memgraph.SearchHit `json:"hits"`
	}{}
	if err := json.Unmarshal([]byte(outParent), &payload); err != nil {
		t.Fatalf("decode parent context json: %v\n%s", err, outParent)
	}
	if payload.Space != grant.ProjectSpace {
		t.Fatalf("expected registered project for --cwd .., got %q", payload.Space)
	}
}

func TestContextReviewCLI(t *testing.T) {
	isolateContextCLI(t)

	// Seed a real gateway route in today's routing history JSONL.
	now := time.Now()
	histDir := gateway.HistoryDir()
	if err := os.MkdirAll(histDir, 0o755); err != nil {
		t.Fatal(err)
	}
	route := gateway.Route{
		ID:      101,
		Time:    now.Add(-5 * time.Minute),
		Agent:   "claude",
		Session: "sess-review-1",
		Model:   "claude-sonnet-4",
		Done:    true,
		Status:  200,
		Usage:   []gateway.RouteUsage{{Input: 10000, CacheRead: 6000}},
		Prompt: &gateway.Prompt{
			Tokens: 16000,
			Window: 200000,
			Turns:  3,
			Parts: []gateway.PromptPart{
				{Kind: gateway.PartSystem, Tokens: 2000},
				{Kind: gateway.PartTools, Tokens: 3000},
				{Kind: gateway.PartChat, Tokens: 11000},
			},
		},
	}
	line, err := json.Marshal(route)
	if err != nil {
		t.Fatal(err)
	}
	dayFile := filepath.Join(histDir, now.Format("2006-01-02")+".jsonl")
	if err := os.WriteFile(dayFile, append(line, '\n'), 0o600); err != nil {
		t.Fatal(err)
	}

	// 1. --json should include gateway routes.
	jsonOut, err := printed(t, func() error {
		return contextCmd([]string{"review", "--days", "7", "--json"})
	})
	if err != nil {
		t.Fatalf("context review --json: %v", err)
	}
	var rep contextops.ReviewReport
	if err := json.Unmarshal([]byte(jsonOut), &rep); err != nil {
		t.Fatalf("decode review report: %v\n%s", err, jsonOut)
	}
	if rep.Summary.GatewayRequests < 1 {
		t.Fatalf("expected non-zero gatewayRequests from routing history, got %+v", rep.Summary)
	}

	// 2. --markdown=false should emit a concise plain-text summary (not Markdown).
	textOut, err := printed(t, func() error {
		return contextCmd([]string{"review", "--days", "7", "--markdown=false"})
	})
	if err != nil {
		t.Fatalf("context review --markdown=false: %v", err)
	}
	if !strings.Contains(textOut, "Context review (7d") || !strings.Contains(textOut, "requests=1") {
		t.Fatalf("unexpected plain-text review output:\n%s", textOut)
	}
	if strings.Contains(textOut, "# 上下文周期复盘") {
		t.Fatalf("expected plain-text output when --markdown=false, got Markdown:\n%s", textOut)
	}
}

func TestParseFlexibleEndOfOptsAndUnknownFlags(t *testing.T) {
	// "-- --dry-run" must keep "--dry-run" as positional argument, not flip the flag.
	fs := flag.NewFlagSet("test", flag.ContinueOnError)
	fs.SetOutput(io.Discard)
	dryRun := fs.Bool("dry-run", false, "dry run")
	space := fs.String("space", "", "space")
	if err := parseFlexible(fs, []string{"--space", "alpha", "--", "--dry-run", "-x"}); err != nil {
		t.Fatalf("parseFlexible with --: %v", err)
	}
	if *dryRun {
		t.Fatal("expected --dry-run after -- not to set dry-run flag")
	}
	if *space != "alpha" {
		t.Fatalf("expected space=alpha, got %q", *space)
	}
	if got := fs.Args(); len(got) != 2 || got[0] != "--dry-run" || got[1] != "-x" {
		t.Fatalf("unexpected positional args after --: %#v", got)
	}

	// Unknown flag must not swallow the following positional argument as a flag value.
	fs2 := flag.NewFlagSet("test-unknown", flag.ContinueOnError)
	fs2.SetOutput(io.Discard)
	fs2.String("space", "", "space")
	err := parseFlexible(fs2, []string{"--bogus", "important-pos", "--space", "beta"})
	if err == nil || !strings.Contains(err.Error(), "bogus") {
		t.Fatalf("expected unknown flag error for --bogus, got %v", err)
	}
}

func TestContextAndMemHelp(t *testing.T) {
	if got := helpFor([]string{"mem"}); got != memUsage {
		t.Fatalf("helpFor(mem) mismatch: %q", got)
	}
	if got := helpFor([]string{"memory"}); got != memUsage {
		t.Fatalf("helpFor(memory) mismatch: %q", got)
	}
	if got := helpFor([]string{"context"}); got != contextCLIUsage {
		t.Fatalf("helpFor(context) mismatch: %q", got)
	}
	helpHome(t)
	if out, err := runOut(t, "mem", "--help"); err != nil || out != memUsage {
		t.Fatalf("run(mem --help): err=%v out=%q", err, out)
	}
	if out, err := runOut(t, "context", "--help"); err != nil || out != contextCLIUsage {
		t.Fatalf("run(context --help): err=%v out=%q", err, out)
	}
}
