package contextops

import (
	"context"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/yetone/magpie/internal/gateway"
	"github.com/yetone/magpie/internal/library"
	"github.com/yetone/magpie/internal/sessions"
)

func isolateDirs(t *testing.T) {
	t.Helper()
	tmp := t.TempDir()
	oldCfg, oldCache := ConfigDir, CacheDir
	ConfigDir = func() string { return tmp + "/config" }
	CacheDir = func() string { return tmp + "/cache" }
	t.Cleanup(func() {
		ConfigDir, CacheDir = oldCfg, oldCache
	})
}

func TestConfigAndUndoRoundTrip(t *testing.T) {
	isolateDirs(t)

	cfg, err := LoadConfig()
	if err != nil {
		t.Fatalf("LoadConfig default: %v", err)
	}
	if cfg.DistillDays != 7 || !cfg.ToolTuneOn || cfg.DigestOn || cfg.MCPOn {
		t.Fatalf("unexpected defaults: %+v", cfg)
	}

	cfg.DistillOn = true
	cfg.DistillModel = "group/cheap"
	cfg.ToolTuneOn = false
	if err := SaveConfig(cfg); err != nil {
		t.Fatalf("SaveConfig: %v", err)
	}
	got, err := LoadConfig()
	if err != nil {
		t.Fatalf("LoadConfig after save: %v", err)
	}
	if !got.DistillOn || got.DistillModel != "group/cheap" || got.ToolTuneOn {
		t.Fatalf("config mismatch: %+v", got)
	}

	rec, err := RecordUndo(UndoRecord{
		Scope: "tune",
		Title: "disable 2 idle tools",
		Steps: []UndoStep{{Kind: "mcp_hub", Target: "mcpHub", PrevBool: false, NewBool: true}},
	})
	if err != nil {
		t.Fatalf("RecordUndo: %v", err)
	}
	if rec.ID == "" {
		t.Fatal("expected generated undo ID")
	}
	list, err := ListUndo("tune")
	if err != nil || len(list) != 1 || list[0].ID != rec.ID {
		t.Fatalf("ListUndo got %+v, err=%v", list, err)
	}
	if err := MarkUndone(rec.ID); err != nil {
		t.Fatalf("MarkUndone: %v", err)
	}
	if _, err := FindUndo("", "tune"); err == nil {
		t.Fatal("expected no non-undone record after MarkUndone")
	}
}

func TestDefaultPrivacyGate(t *testing.T) {
	gate := DefaultPrivacyGate{}
	clean, restore, err := gate.Sanitize(context.Background(), "token=sk-ant-api03-abcdefghijklmnopqrstuvwxyz123456", SensitivityNormal, true)
	if err != nil {
		t.Fatalf("Sanitize normal: %v", err)
	}
	if strings.Contains(clean, "sk-ant-api03") {
		t.Fatalf("expected secret scrubbed, got %q", clean)
	}
	if restore("ok") != "ok" {
		t.Fatal("expected identity restore")
	}

	if _, _, err := gate.Sanitize(context.Background(), "private note", SensitivityLocalOnly, true); err != ErrLocalOnlyBlocked {
		t.Fatalf("expected ErrLocalOnlyBlocked, got %v", err)
	}
	if _, _, err := gate.Sanitize(context.Background(), "private note", SensitivityLocalOnly, false); err != nil {
		t.Fatalf("expected local-only allowed locally, got %v", err)
	}
}

func TestBuildReviewAndPromptDiet(t *testing.T) {
	now := time.Date(2026, 12, 13, 18, 0, 0, 0, time.UTC)

	routes := []gateway.Route{
		{
			Time:    now.Add(-2 * time.Hour),
			Agent:   "claude",
			Session: "s1",
			Model:   "claude-sonnet",
			Status:  200,
			Usage:   []gateway.RouteUsage{{CacheRead: 90_000}},
			Prompt: &gateway.Prompt{
				Window: 200_000,
				Tokens: 160_000,
				Turns:  12,
				Parts: []gateway.PromptPart{
					{Kind: gateway.PartSystem, Tokens: 6_000},
					{Kind: gateway.PartTools, Tokens: 14_000, Items: []gateway.PromptItem{
						{Name: "mcp__github__list_gists", Tag: "mcp", N: 1, Tokens: 3_200},
						{Name: "mcp__github__create_gist", Tag: "mcp", N: 1, Tokens: 2_800},
						{Name: "mcp__linear__list_issues", Tag: "mcp", N: 16, Tokens: 8_000},
					}},
					{Kind: gateway.PartSkills, Tokens: 2_000, Items: []gateway.PromptItem{{Name: "unused-skill", Tokens: 80}}},
					{Kind: gateway.PartMemory, Tokens: 24_000, Items: []gateway.PromptItem{{Name: "CLAUDE.md", Tokens: 24_000}}},
					{Kind: gateway.PartResults, Tokens: 64_000, Items: []gateway.PromptItem{{Name: "shell", Tag: "shell", N: 8, Tokens: 64_000}}},
					{Kind: gateway.PartChat, Tokens: 50_000},
				},
			},
		},
		// Simulate compaction drop on next turn + repeated exposures of idle MCP tools
		{
			Time:    now.Add(-90 * time.Minute),
			Agent:   "claude",
			Session: "s1",
			Model:   "claude-sonnet",
			Status:  200,
			Usage:   []gateway.RouteUsage{{CacheRead: 40_000}},
			Prompt: &gateway.Prompt{
				Window: 200_000,
				Tokens: 60_000,
				Turns:  13,
				Parts: []gateway.PromptPart{
					{Kind: gateway.PartSystem, Tokens: 6_000},
					{Kind: gateway.PartTools, Tokens: 14_000, Items: []gateway.PromptItem{
						{Name: "mcp__github__list_gists", Tag: "mcp", N: 1, Tokens: 3_200},
						{Name: "mcp__github__create_gist", Tag: "mcp", N: 1, Tokens: 2_800},
						{Name: "mcp__linear__list_issues", Tag: "mcp", N: 16, Tokens: 8_000},
					}},
					{Kind: gateway.PartResults, Tokens: 22_000, Items: []gateway.PromptItem{{Name: "shell", Tag: "shell", N: 3, Tokens: 22_000}}},
					{Kind: gateway.PartChat, Tokens: 18_000},
				},
			},
		},
		{
			Time:    now.Add(-60 * time.Minute),
			Agent:   "claude",
			Session: "s1",
			Model:   "claude-sonnet",
			Status:  500,
			Error:   "rate_limit",
			Prompt: &gateway.Prompt{
				Window: 200_000,
				Tokens: 65_000,
				Turns:  14,
				Parts: []gateway.PromptPart{
					{Kind: gateway.PartSystem, Tokens: 6_000},
					{Kind: gateway.PartTools, Tokens: 14_000, Items: []gateway.PromptItem{
						{Name: "mcp__github__list_gists", Tag: "mcp", N: 1, Tokens: 3_200},
						{Name: "mcp__github__create_gist", Tag: "mcp", N: 1, Tokens: 2_800},
					}},
					{Kind: gateway.PartResults, Tokens: 25_000, Items: []gateway.PromptItem{{Name: "shell", Tag: "shell", N: 4, Tokens: 25_000}}},
					{Kind: gateway.PartChat, Tokens: 20_000},
				},
			},
		},
	}

	lib := &library.View{
		MCPHub: false,
		Agents: []library.AgentView{
			{ID: "claude", Name: "Claude Code", ToolsOff: true},
			{ID: "old-agent", Name: "Old Agent", Gone: true},
		},
		Servers: []library.ServerView{
			{Server: &library.Server{Name: "github", Agents: []string{"claude"}, DisabledTools: []string{"manual_off"}}},
			{Server: &library.Server{Name: "linear", Agents: []string{"claude"}}, Problems: map[string]string{"claude": "missing token"}},
		},
		Skills: []library.SkillView{
			{Name: "unused-skill", Description: strings.Repeat("a", 280), Agents: []string{"claude"}},
			{Name: "unused-2", Description: strings.Repeat("b", 180), Agents: []string{"claude"}},
			{Name: "unused-3", Description: strings.Repeat("c", 180), Agents: []string{"claude", "old-agent"}, Missing: true},
		},
	}
	iv := &library.InstructionsView{
		Sets: []library.SetView{
			{ID: "default", Name: "Default", Text: strings.Repeat("rule line\n", 1400), Active: true},
		},
		Agents: []library.AgentInstructions{
			{Agent: "claude", Name: "Claude Code", On: true},
		},
	}

	report := BuildReview(ReviewInput{
		Days:         7,
		Now:          now,
		Routes:       routes,
		Sessions:     []sessions.Session{{Agent: "claude", ID: "s1", Title: "Refactor gateway", Last: now.Add(-60 * time.Minute), Tokens: sessions.Tokens{Input: 1000, Output: 500}}},
		Library:      lib,
		Instructions: iv,
	})

	if report.Summary.GatewayRequests != 3 || report.Summary.Sessions != 1 {
		t.Fatalf("unexpected summary: %+v", report.Summary)
	}
	if report.Summary.Compacts != 1 || report.Summary.PendingDistill != 1 {
		t.Fatalf("expected 1 compact & 1 pending distill, got %+v", report.Summary)
	}
	if len(report.Anomalies) != 1 {
		t.Fatalf("expected 1 anomaly, got %d", len(report.Anomalies))
	}
	an := report.Anomalies[0]
	for _, want := range []string{"giant", "results_bloat", "distill_pending"} {
		if !slices.Contains(an.Reasons, want) {
			t.Errorf("anomaly missing reason %q: %+v", want, an.Reasons)
		}
	}

	diet := BuildPromptDiet(report, lib)
	if len(diet) < 3 {
		t.Fatalf("expected multiple prompt diet findings, got %+v", diet)
	}

	md := RenderReviewMarkdown(report)
	if !strings.Contains(md, "Refactor gateway") || !strings.Contains(md, "mcp__github__list_gists") {
		t.Fatalf("markdown report missing expected sections:\n%s", md)
	}
}

func TestBuildReviewNoPhantomCompactionAcrossCallsAndRoutes(t *testing.T) {
	now := time.Now().UTC()
	calls := []sessions.Call{
		{Time: now.Add(-10 * time.Minute), Agent: "claude", Session: "s-overlap", Tokens: sessions.Tokens{Input: 50_000}},
		{Time: now.Add(-9 * time.Minute), Agent: "claude", Session: "s-overlap", Tokens: sessions.Tokens{Input: 120_000}},
	}
	routes := []gateway.Route{
		{ID: 1, Time: now.Add(-10 * time.Minute), Agent: "claude", Session: "s-overlap", Status: 200, Prompt: &gateway.Prompt{Tokens: 50_000, Window: 200_000}},
		{ID: 2, Time: now.Add(-9 * time.Minute), Agent: "claude", Session: "s-overlap", Status: 200, Prompt: &gateway.Prompt{Tokens: 120_000, Window: 200_000}},
	}
	rep := BuildReview(ReviewInput{
		Days:   7,
		Now:    now,
		Calls:  calls,
		Routes: routes,
	})
	if rep.Summary.Compacts != 0 {
		t.Fatalf("expected 0 compactions when Calls and Routes overlap on same session, got %d", rep.Summary.Compacts)
	}
	if rep.Summary.Sessions != 1 {
		t.Fatalf("expected 1 session, got %d", rep.Summary.Sessions)
	}
}

type fakeApplier struct {
	disabled map[string][]string
	mcpHub   bool
	ctxMode  map[string]bool
	rtk      map[string]bool
	skills   map[string][]string
}

func (f *fakeApplier) GetServerDisabledTools(server string) ([]string, bool) {
	v, ok := f.disabled[server]
	return slices.Clone(v), ok
}
func (f *fakeApplier) SetServerDisabledTools(server string, off []string) error {
	f.disabled[server] = slices.Clone(off)
	return nil
}
func (f *fakeApplier) GetMCPHub() bool         { return f.mcpHub }
func (f *fakeApplier) SetMCPHub(on bool) error { f.mcpHub = on; return nil }
func (f *fakeApplier) SetCtxMode(id string, on bool) error {
	f.ctxMode[id] = on
	return nil
}
func (f *fakeApplier) SetRTK(id string, on bool) error {
	f.rtk[id] = on
	return nil
}
func (f *fakeApplier) GetSkillAgents(skill string) ([]string, bool) {
	v, ok := f.skills[skill]
	return slices.Clone(v), ok
}
func (f *fakeApplier) SetSkillAgents(skill string, agents []string) error {
	f.skills[skill] = slices.Clone(agents)
	return nil
}

func TestHarnessToolsRecommendationsApplyAndUndoPreservesManual(t *testing.T) {
	isolateDirs(t)

	report := ReviewReport{
		Days: 7,
		Signals: []ContextSignal{
			{Agent: "claude", ResultsShare: 0.42},
			{Agent: "agy", ResultsShare: 0.36},
		},
		Assets: AssetOverview{
			Tools: []ToolStat{
				{Agent: "claude", Name: "mcp__github__list_gists", Server: "github", IsMCP: true, ToolCount: 1, Exposures: 10, AvgDefTokens: 3200, IdleExposure: true},
				{Agent: "claude", Name: "mcp__github__create_gist", Server: "github", IsMCP: true, ToolCount: 1, Exposures: 10, AvgDefTokens: 2800, IdleExposure: true},
				{Agent: "claude", Name: "mcp__linear__list_issues", Server: "linear", IsMCP: true, ToolCount: 16, Exposures: 10, AvgDefTokens: 5000, IdleExposure: false},
			},
		},
	}
	lib := &library.View{
		MCPHub: false,
		Agents: []library.AgentView{
			{ID: "claude", Name: "Claude Code", ToolsOff: true},
			{ID: "agy", Name: "Antigravity", ToolsOff: false},
		},
		Servers: []library.ServerView{
			{Server: &library.Server{Name: "github", Agents: []string{"claude"}, DisabledTools: []string{"manual_off"}}},
			{Server: &library.Server{Name: "linear", Agents: []string{"claude"}}},
		},
	}
	ctxMode := &library.CtxModeView{
		NodeOK: true,
		Agents: []library.CtxModeAgent{{ID: "claude", Name: "Claude Code", On: false}},
	}

	recs := BuildToolRecommendations(ToolTuneInput{
		Report:  report,
		Library: lib,
		CtxMode: ctxMode,
	})

	wantIDs := []string{"tooltune:disable:github", "tooltune:mcp-hub", "tooltune:ctxmode:claude", "tooltune:fasttools:agy"}
	gotIDs := make([]string, 0, len(recs))
	for _, r := range recs {
		gotIDs = append(gotIDs, r.ID)
	}
	for _, w := range wantIDs {
		if !slices.Contains(gotIDs, w) {
			t.Fatalf("missing recommendation %q in %+v", w, gotIDs)
		}
	}

	// Ensure advisory item cannot be force-applied.
	applier := &fakeApplier{
		disabled: map[string][]string{"github": {"manual_off"}},
		ctxMode:  map[string]bool{"claude": false},
		rtk:      map[string]bool{},
		skills:   map[string][]string{},
	}
	if _, err := ApplyToolRecommendations([]string{"tooltune:fasttools:agy"}, recs, applier); err == nil {
		t.Fatal("expected advisory recommendation to refuse Apply")
	}

	// Apply selected auto recommendations.
	undoRec, err := ApplyToolRecommendations([]string{"tooltune:disable:github", "tooltune:mcp-hub", "tooltune:ctxmode:claude"}, recs, applier)
	if err != nil {
		t.Fatalf("ApplyToolRecommendations: %v", err)
	}
	if !applier.mcpHub || !applier.ctxMode["claude"] {
		t.Fatalf("expected mcpHub and ctxMode turned on: %+v", applier)
	}
	wantDisabled := []string{"create_gist", "list_gists", "manual_off"}
	if !slices.Equal(applier.disabled["github"], wantDisabled) {
		t.Fatalf("disabled tools = %v, want %v", applier.disabled["github"], wantDisabled)
	}

	// Simulate user manually disabling another tool AFTER applying.
	applier.disabled["github"] = append(applier.disabled["github"], "user_added_later")

	// Undo must remove only tools added by Moepie, preserving BOTH manual_off and user_added_later.
	if _, err := UndoToolAdjustment(undoRec.ID, applier); err != nil {
		t.Fatalf("UndoToolAdjustment: %v", err)
	}
	if applier.mcpHub || applier.ctxMode["claude"] {
		t.Fatalf("expected mcpHub and ctxMode reverted: %+v", applier)
	}
	if !slices.Equal(applier.disabled["github"], []string{"manual_off", "user_added_later"}) {
		t.Fatalf("undo corrupted manual tools: got %v", applier.disabled["github"])
	}
}
