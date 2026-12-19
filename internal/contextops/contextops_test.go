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

	maskedInput := "Contact alice@acme.io or 13812345678 with sk-ant-api03-abcdefghijklmnopqrstuvwxyz123456"
	normalOut, _, err := gate.Sanitize(context.Background(), maskedInput, SensitivityNormal, true)
	if err != nil {
		t.Fatalf("Sanitize normal PII check: %v", err)
	}
	if strings.Contains(normalOut, "sk-ant-api03") || !strings.Contains(normalOut, "alice@acme.io") {
		t.Fatalf("expected SensitivityNormal to scrub secrets only, got %q", normalOut)
	}
	maskedOut, _, err := gate.Sanitize(context.Background(), maskedInput, SensitivityMasked, true)
	if err != nil {
		t.Fatalf("Sanitize masked: %v", err)
	}
	if strings.Contains(maskedOut, "alice@acme.io") || strings.Contains(maskedOut, "13812345678") || strings.Contains(maskedOut, "sk-ant-api03") {
		t.Fatalf("expected SensitivityMasked to scrub PII and secrets, got %q", maskedOut)
	}
}

func TestUndoPerScopeRetentionAndUpdateUndo(t *testing.T) {
	isolateDirs(t)

	t1, err := RecordUndo(UndoRecord{
		Scope: "tune",
		Title: "tune-1",
		Steps: []UndoStep{{Kind: "mcp_hub", Target: "mcpHub", PrevBool: false, NewBool: true}},
	})
	if err != nil {
		t.Fatalf("RecordUndo tune-1: %v", err)
	}
	t2, err := RecordUndo(UndoRecord{
		Scope: "clean",
		Title: "clean-1",
		Steps: []UndoStep{{Kind: "memory_status", Target: "m1", PrevStatus: "superseded"}},
	})
	if err != nil {
		t.Fatalf("RecordUndo clean-1: %v", err)
	}

	// Write 35 organize records; must NOT evict tune or clean records.
	var lastOrg UndoRecord
	for i := 0; i < 35; i++ {
		rec, err := RecordUndo(UndoRecord{
			Scope: "organize",
			Title: "org-" + strings.Repeat("x", 1) + string(rune('a'+(i%26))),
			Steps: []UndoStep{{Kind: "memory_status", Target: "m", PrevTitle: "old", PrevBody: "body"}},
		})
		if err != nil {
			t.Fatalf("RecordUndo organize %d: %v", i, err)
		}
		lastOrg = rec
	}

	tuneList, err := ListUndo("tune")
	if err != nil || len(tuneList) != 1 || tuneList[0].ID != t1.ID {
		t.Fatalf("expected tune record preserved, got %+v err=%v", tuneList, err)
	}
	cleanList, err := ListUndo("clean")
	if err != nil || len(cleanList) != 1 || cleanList[0].ID != t2.ID {
		t.Fatalf("expected clean record preserved, got %+v err=%v", cleanList, err)
	}
	orgList, err := ListUndo("organize")
	if err != nil || len(orgList) != maxUndoRecords {
		t.Fatalf("expected %d organize records, got %d err=%v", maxUndoRecords, len(orgList), err)
	}
	if orgList[0].ID != lastOrg.ID {
		t.Fatalf("expected newest organize record first, got %q want %q", orgList[0].ID, lastOrg.ID)
	}

	t1.Steps[0].Undone = true
	if err := UpdateUndo(t1); err != nil {
		t.Fatalf("UpdateUndo: %v", err)
	}
	got, err := FindUndo(t1.ID, "tune")
	if err != nil || !got.Steps[0].Undone {
		t.Fatalf("expected updated step persisted, got %+v err=%v", got, err)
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
			Done:    true,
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
			Done:    true,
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
			Done:    true,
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
		{ID: 1, Time: now.Add(-10 * time.Minute), Agent: "claude", Session: "s-overlap", Done: true, Status: 200, Prompt: &gateway.Prompt{Tokens: 50_000, Window: 200_000}},
		{ID: 2, Time: now.Add(-9 * time.Minute), Agent: "claude", Session: "s-overlap", Done: true, Status: 200, Prompt: &gateway.Prompt{Tokens: 120_000, Window: 200_000}},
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
func (f *fakeApplier) GetMCPHub() bool           { return f.mcpHub }
func (f *fakeApplier) SetMCPHub(on bool) error   { f.mcpHub = on; return nil }
func (f *fakeApplier) GetCtxMode(id string) bool { return f.ctxMode[id] }
func (f *fakeApplier) SetCtxMode(id string, on bool) error {
	f.ctxMode[id] = on
	return nil
}
func (f *fakeApplier) GetRTK(id string) bool { return f.rtk[id] }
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

func TestBuildReviewMCPServerCorrelationAndCumulativeResults(t *testing.T) {
	now := time.Date(2026, 12, 14, 12, 0, 0, 0, time.UTC)

	makePrompt := func(tok int, resItems []gateway.PromptItem) *gateway.Prompt {
		return &gateway.Prompt{
			Window: 200_000,
			Tokens: tok,
			Turns:  4,
			Parts: []gateway.PromptPart{
				{Kind: gateway.PartSystem, Tokens: 4_000},
				{Kind: gateway.PartTools, Tokens: 6_500, Items: []gateway.PromptItem{
					{Name: "github", Tag: "mcp", N: 12, Tokens: 4_000},
					{Name: "notion", Tag: "mcp", N: 8, Tokens: 2_500},
				}},
				{Kind: gateway.PartSkills, Tokens: 1_200, Items: []gateway.PromptItem{
					{Name: "skills", Tag: "skills", Tokens: 1_200},
				}},
				{Kind: gateway.PartResults, Tokens: 4_000, Items: resItems},
				{Kind: gateway.PartChat, Tokens: tok - 15_700},
			},
		}
	}

	routes := []gateway.Route{
		// Session s1 turns 1..4 (PartResults is cumulative across turns).
		{
			ID: 1, Time: now.Add(-4 * time.Hour), Agent: "claude", Session: "s1", Done: true, Status: 200,
			Usage:  []gateway.RouteUsage{{Provider: "anthropic", Input: 10_000, CacheRead: 40_000}},
			Prompt: makePrompt(50_000, nil),
		},
		{
			ID: 2, Time: now.Add(-3 * time.Hour), Agent: "claude", Session: "s1", Done: true, Status: 200,
			Usage: []gateway.RouteUsage{{Provider: "anthropic", Input: 10_000, CacheRead: 50_000}},
			Prompt: makePrompt(60_000, []gateway.PromptItem{
				{Name: "mcp__github__list_issues", Tag: "result", N: 1, Tokens: 800},
			}),
		},
		{
			ID: 3, Time: now.Add(-2 * time.Hour), Agent: "claude", Session: "s1", Done: true, Status: 200,
			Usage: []gateway.RouteUsage{{Provider: "anthropic", Input: 10_000, CacheRead: 60_000}},
			Prompt: makePrompt(70_000, []gateway.PromptItem{
				{Name: "mcp__github__list_issues", Tag: "result", N: 2, Tokens: 1_500},
				{Name: "github_get_pr", Tag: "result", N: 1, Tokens: 600},
			}),
		},
		{
			ID: 4, Time: now.Add(-90 * time.Minute), Agent: "claude", Session: "s1", Done: true, Status: 200,
			Usage: []gateway.RouteUsage{{Provider: "anthropic", Input: 10_000, CacheRead: 70_000}},
			Prompt: makePrompt(80_000, []gateway.PromptItem{
				{Name: "mcp__github__list_issues", Tag: "result", N: 2, Tokens: 1_500},
				{Name: "github_get_pr", Tag: "result", N: 1, Tokens: 600},
			}),
		},
		// Toolless classifier call in tool-bearing session s1: must NOT trigger phantom compaction!
		{
			ID: 5, Time: now.Add(-85 * time.Minute), Agent: "claude", Session: "s1", Done: true, Status: 200,
			Usage:  []gateway.RouteUsage{{Provider: "anthropic", Input: 20_000}},
			Prompt: &gateway.Prompt{Window: 200_000, Tokens: 20_000, Parts: []gateway.PromptPart{{Kind: gateway.PartSystem, Tokens: 20_000}}},
		},
		// Unfinished, side helper, subagent, and HTTP 500 routes: must NOT pollute compaction/tools/toolErrs.
		{
			ID: 6, Time: now.Add(-80 * time.Minute), Agent: "claude", Session: "s1", Done: false, Status: 200,
			Prompt: makePrompt(25_000, nil),
		},
		{
			ID: 7, Time: now.Add(-75 * time.Minute), Agent: "claude", Session: "s1", Done: true, Kind: "title", Status: 200,
			Prompt: makePrompt(25_000, nil),
		},
		{
			ID: 8, Time: now.Add(-70 * time.Minute), Agent: "claude", Session: "s1", Done: true, Sub: "explore", Status: 200,
			Prompt: makePrompt(25_000, nil),
		},
		{
			ID: 9, Time: now.Add(-65 * time.Minute), Agent: "claude", Session: "s1", Done: true, Status: 500, Error: "upstream 500",
			Prompt: makePrompt(25_000, []gateway.PromptItem{{Name: "mcp__github__list_issues", Tag: "result", N: 2, Tokens: 1_500}}),
		},
		// Session s2: calls mcp__github__list_issues once.
		{
			ID: 10, Time: now.Add(-50 * time.Minute), Agent: "claude", Session: "s2", Done: true, Status: 200,
			Usage: []gateway.RouteUsage{{Provider: "anthropic", Input: 10_000, CacheRead: 30_000}},
			Prompt: makePrompt(40_000, []gateway.PromptItem{
				{Name: "mcp__github__list_issues", Tag: "result", N: 1, Tokens: 900},
			}),
		},
	}

	lib := &library.View{
		Skills: []library.SkillView{
			{Name: "skill-a", Description: "short", Agents: []string{"claude"}},
			{Name: "skill-b", Description: "short", Agents: []string{"claude"}},
			{Name: "skill-c", Description: "short", Agents: []string{"claude"}},
			{Name: "cjk-skill", Description: strings.Repeat("测", 150), Agents: []string{"claude"}}, // 450 bytes, 150 runes (< 260!)
		},
	}

	rep := BuildReview(ReviewInput{
		Days:    7,
		Now:     now,
		Routes:  routes,
		Library: lib,
		Sessions: []sessions.Session{
			// Single-turn session with output > 0 and no gateway/call turns: must NOT fabricate PendingDistill.
			{Agent: "claude", ID: "short-native", Title: "Quick check", Last: now.Add(-2 * time.Hour), Tokens: sessions.Tokens{Input: 100, Output: 50}},
		},
	})

	if rep.Summary.Compacts != 0 {
		t.Fatalf("expected 0 compactions (classifier/subagent/failed routes ignored), got %d", rep.Summary.Compacts)
	}
	if rep.Summary.Errors != 1 {
		t.Fatalf("expected 1 error from failed route, got %d", rep.Summary.Errors)
	}
	// Only s1 and s2 have >=2 turns and are past quiet age; short-native must NOT be pending distill.
	if rep.Summary.PendingDistill != 2 {
		t.Fatalf("expected 2 pending distill (no phantom turn fabrication), got %d", rep.Summary.PendingDistill)
	}

	// Verify ToolErrorRates was NOT populated from HTTP 500 blaming historical PartResults.
	if len(rep.Signals) != 1 || len(rep.Signals[0].ToolErrorRates) != 0 {
		t.Fatalf("expected no bogus tool error attribution from HTTP 500, got %+v", rep.Signals)
	}

	byTool := map[string]ToolStat{}
	for _, ts := range rep.Assets.Tools {
		byTool[ts.Name] = ts
	}
	if _, disjoint := byTool["mcp__github__list_issues"]; disjoint {
		t.Fatalf("expected MCP tool result correlated to server row, found disjoint row: %+v", byTool)
	}
	gh, ok := byTool["github"]
	if !ok {
		t.Fatalf("missing github server tool row: %+v", byTool)
	}
	// s1: max(2 list_issues) + max(1 get_pr) = 3; s2: max(1 list_issues) = 1 -> total 4 calls, 3000 tokens.
	if gh.Exposures != 5 || gh.ResultCalls != 4 || gh.ResultTokens != 3_000 || gh.IdleExposure {
		t.Fatalf("unexpected github correlated stats: %+v", gh)
	}
	nt, ok := byTool["notion"]
	if !ok || !nt.IdleExposure || nt.ResultCalls != 0 {
		t.Fatalf("expected notion to stay idle, got %+v", nt)
	}

	// Aggregate PartSkills {Name: "skills", Tag: "skills"} must NOT mark skills unused,
	// and CJK skill (< 260 runes, >= 260 bytes) must NOT be flagged oversized.
	for _, sk := range rep.Assets.Skills {
		if slices.Contains(sk.Flags, "unused") {
			t.Fatalf("skill %q falsely marked unused with aggregate PartSkills: %+v", sk.Name, sk)
		}
		if sk.Name == "cjk-skill" && slices.Contains(sk.Flags, "oversized") {
			t.Fatalf("cjk-skill with 150 runes falsely flagged oversized: %+v", sk)
		}
	}
	diet := BuildPromptDiet(rep, lib)
	for _, d := range diet {
		if d.ID == "diet:skills-unused" {
			t.Fatalf("unexpected diet:skills-unused with no per-skill telemetry: %+v", d)
		}
	}
}

func TestBuildReviewAvailableAgentsPreservedAndDietGuards(t *testing.T) {
	now := time.Date(2026, 12, 14, 12, 0, 0, 0, time.UTC)

	rep := BuildReview(ReviewInput{
		Days:        7,
		AgentFilter: "gemini",
		Now:         now,
		Sessions: []sessions.Session{
			{Agent: "claude", ID: "s1", Last: now.Add(-1 * time.Hour)},
		},
		Calls: []sessions.Call{
			{Time: now.Add(-1 * time.Hour), Agent: "codex", Session: "c1", Error: "boom", Tokens: sessions.Tokens{Input: 1000, CacheRead: 4000}},
		},
		Routes: []gateway.Route{
			{ID: 1, Time: now.Add(-1 * time.Hour), Agent: "opencode", Session: "o1", Done: true, Status: 200},
		},
	})
	if len(rep.Signals) != 0 {
		t.Fatalf("expected 0 signals for unmatched filter, got %+v", rep.Signals)
	}
	wantAvail := []string{"claude", "codex", "opencode"}
	if !slices.Equal(rep.AvailableAgents, wantAvail) {
		t.Fatalf("AvailableAgents = %v, want %v", rep.AvailableAgents, wantAvail)
	}

	// Unfiltered Calls-only report must still populate Summary.Errors and Summary.CacheHitRate.
	callsOnly := BuildReview(ReviewInput{
		Days: 7,
		Now:  now,
		Calls: []sessions.Call{
			{Time: now.Add(-1 * time.Hour), Agent: "codex", Session: "c1", Error: "err1", Tokens: sessions.Tokens{Input: 1000, CacheRead: 4000}},
		},
	})
	if callsOnly.Summary.Errors != 1 || callsOnly.Summary.CacheHitRate != 0.8 {
		t.Fatalf("expected Summary.Errors=1 CacheHitRate=0.8 from Calls, got %+v", callsOnly.Summary)
	}

	// Diet guards: inactive instruction set skipped, empty default set named "Default",
	// disabled/offHere skills skipped, MCP footprint max-per-agent (not summed across agents).
	lib := &library.View{
		Skills: []library.SkillView{
			{Name: "disabled-sk", Description: strings.Repeat("a", 300), Agents: nil},
			{Name: "offhere-sk", Description: strings.Repeat("b", 300), Agents: []string{"claude"}, OffHere: true},
		},
	}
	iv := &library.InstructionsView{
		Sets: []library.SetView{
			{ID: "default", Name: "", Text: strings.Repeat("rule\n", 3000), Active: true},
			{ID: "inactive", Name: "Unused Big Set", Text: strings.Repeat("rule\n", 3000), Active: false},
		},
		Agents: []library.AgentInstructions{{Agent: "claude", Name: "Claude", On: true}},
	}
	dietRep := BuildReview(ReviewInput{Days: 7, Now: now, Library: lib, Instructions: iv})
	dietRep.Assets.Tools = []ToolStat{
		{Agent: "claude", Name: "github", IsMCP: true, AvgDefTokens: 4_000},
		{Agent: "codex", Name: "github", IsMCP: true, AvgDefTokens: 4_000},
	}
	diet := BuildPromptDiet(dietRep, lib)
	ids := map[string]bool{}
	for _, d := range diet {
		ids[d.ID] = true
	}
	if !ids["diet:instruction:Default"] {
		t.Fatalf("expected empty default set named Default in diet, got %+v", diet)
	}
	if ids["diet:instruction:Unused Big Set"] {
		t.Fatalf("inactive instruction set should be skipped: %+v", diet)
	}
	if ids["diet:skill-desc:disabled-sk"] || ids["diet:skill-desc:offhere-sk"] {
		t.Fatalf("disabled/offHere skills should be skipped: %+v", diet)
	}
	if ids["diet:mcp-defs"] {
		t.Fatalf("expected max-per-agent MCP footprint (4000 < 6000) not to fire: %+v", diet)
	}
}

func TestRenderReviewMarkdownScrubsSecretsAndNewlines(t *testing.T) {
	rep := ReviewReport{
		Days:        7,
		GeneratedAt: time.Date(2026, 12, 14, 12, 0, 0, 0, time.UTC),
		Anomalies: []SessionAnomaly{
			{
				Agent:         "claude",
				SessionID:     "s1",
				Title:         "Fix token sk-ant-api03-abcdefghijklmnopqrstuvwxyz123456\nline2 | pipe",
				PeakTokens:    100_000,
				Window:        200_000,
				PeakFill:      0.5,
				Reasons:       []string{"giant"},
				DistillStatus: "pending",
			},
		},
	}
	md := RenderReviewMarkdown(rep)
	if strings.Contains(md, "sk-ant-api03") {
		t.Fatalf("expected secret scrubbed from markdown:\n%s", md)
	}
	if strings.Contains(md, "line2 | pipe") {
		t.Fatalf("expected pipe escaped in markdown cell:\n%s", md)
	}
	if !strings.Contains(md, "line2 \\| pipe") {
		t.Fatalf("expected newline flattened and pipe escaped:\n%s", md)
	}
}

type partialFailApplier struct {
	fakeApplier
	ctxCalls    int
	hubCalls    int
	failHubOnce bool
}

func (p *partialFailApplier) SetMCPHub(on bool) error {
	p.hubCalls++
	if !on && p.failHubOnce {
		p.failHubOnce = false
		return context.DeadlineExceeded
	}
	return p.fakeApplier.SetMCPHub(on)
}

func (p *partialFailApplier) SetCtxMode(id string, on bool) error {
	p.ctxCalls++
	return p.fakeApplier.SetCtxMode(id, on)
}

func TestToolRecommendationsCrossAgentAndDedupAndPartialUndo(t *testing.T) {
	isolateDirs(t)

	// Cross-agent active MCP tool must NOT be disabled; enable_mcp_hub blocked by NoRemote / "magpie" / per-agent max;
	// compressor dedup picks highest share, sets AgentID, handles #profile and WSL RTK check.
	report := ReviewReport{
		Days: 7,
		Signals: []ContextSignal{
			{Agent: "claude", ResultsShare: 0.35},
			{Agent: "claude-code", ResultsShare: 0.55},
			{Agent: "codex#work", ResultsShare: 0.42},
		},
		Assets: AssetOverview{
			Tools: []ToolStat{
				{Agent: "claude", Name: "mcp__github__list_gists", Server: "github", IsMCP: true, ToolCount: 1, Exposures: 10, AvgDefTokens: 2000, IdleExposure: true},
				{Agent: "claude", Name: "mcp__github__create_gist", Server: "github", IsMCP: true, ToolCount: 1, Exposures: 10, AvgDefTokens: 2000, IdleExposure: true},
				// codex actively called list_gists -> must block disabling list_gists globally!
				{Agent: "codex", Name: "mcp__github__list_gists", Server: "github", IsMCP: true, ToolCount: 1, Exposures: 6, AvgDefTokens: 2000, ResultCalls: 3, IdleExposure: false},
			},
		},
	}
	lib := &library.View{
		MCPHub: false,
		Agents: []library.AgentView{
			{ID: "claude", Name: "Claude Code", ToolsOff: true, NoRemote: true},
			{ID: "codex#work", Name: "Codex", ToolsOff: true, NoRemote: true},
		},
		Servers: []library.ServerView{
			{Server: &library.Server{Name: "github", Agents: []string{"claude", "codex#work"}}},
		},
	}
	ctxMode := &library.CtxModeView{
		NodeOK: true,
		Agents: []library.CtxModeAgent{{ID: "claude", Name: "Claude Code", On: false}},
	}
	rtk := &library.RTKView{
		Path: "/usr/local/bin/rtk",
		Agents: []library.RTKAgent{
			// WSL agent whose distro has no RTK installed -> must be skipped!
			{ID: "codex@wsl:Ubuntu", Name: "Codex WSL", WSL: "Ubuntu", On: false},
			// Native agent -> eligible!
			{ID: "codex#work", Name: "Codex Work", On: false},
		},
		WSL: []library.RTKDistro{{Name: "Ubuntu", Path: ""}},
	}

	recs := BuildToolRecommendations(ToolTuneInput{Report: report, Library: lib, CtxMode: ctxMode, RTK: rtk})
	byID := map[string]ToolRecommendation{}
	ctxCount := 0
	for _, r := range recs {
		byID[r.ID] = r
		if r.Compressor == "context-mode" {
			ctxCount++
		}
	}
	ghRec, ok := byID["tooltune:disable:github"]
	if !ok {
		t.Fatalf("expected github disable rec for create_gist, got %+v", recs)
	}
	if !slices.Equal(ghRec.Tools, []string{"create_gist"}) {
		t.Fatalf("expected only create_gist disabled (list_gists active on codex), got %v", ghRec.Tools)
	}
	if _, hub := byID["tooltune:mcp-hub"]; hub {
		t.Fatalf("expected no enable_mcp_hub when all agents are NoRemote and max tokens < 6000: %+v", recs)
	}
	if ctxCount != 1 {
		t.Fatalf("expected 1 deduplicated context-mode rec, got %d in %+v", ctxCount, recs)
	}
	ctxRec := byID["tooltune:ctxmode:claude"]
	if ctxRec.AgentID != "claude" || !strings.Contains(ctxRec.Evidence, "55%") {
		t.Fatalf("expected highest share (55%%) and explicit AgentID, got %+v", ctxRec)
	}
	rtkRec, ok := byID["tooltune:rtk:codex#work"]
	if !ok || rtkRec.AgentID != "codex#work" {
		t.Fatalf("expected native codex#work RTK rec (skipping uninstalled WSL distro), got %+v", recs)
	}

	// Existing "magpie" server must also suppress enable_mcp_hub even when HTTP agent and heavy tokens exist.
	libMagpie := &library.View{
		Agents: []library.AgentView{{ID: "claude", Name: "Claude Code"}},
		Servers: []library.ServerView{
			{Server: &library.Server{Name: "magpie", Agents: []string{"claude"}}},
			{Server: &library.Server{Name: "github", Agents: []string{"claude"}}},
		},
	}
	heavyRep := ReviewReport{
		Days: 7,
		Assets: AssetOverview{
			Tools: []ToolStat{{Agent: "claude", Name: "github", IsMCP: true, ToolCount: 20, AvgDefTokens: 8_000}},
		},
	}
	for _, r := range BuildToolRecommendations(ToolTuneInput{Report: heavyRep, Library: libMagpie}) {
		if r.Category == "enable_mcp_hub" {
			t.Fatalf("expected no enable_mcp_hub when server named magpie exists: %+v", r)
		}
	}

	// Duplicate IDs + real PrevBool + partial-failure Undo retry without re-running completed step.
	applier := &partialFailApplier{
		fakeApplier: fakeApplier{
			disabled: map[string][]string{},
			mcpHub:   false,
			ctxMode:  map[string]bool{"claude": true}, // already true -> PrevBool must record true!
			rtk:      map[string]bool{},
			skills:   map[string][]string{},
		},
		failHubOnce: true,
	}
	hubRec := ToolRecommendation{ID: "tooltune:mcp-hub", Category: "enable_mcp_hub", SupportLevel: "auto", Title: "Enable Hub", CanUndo: true}
	undoRec, err := ApplyToolRecommendations(
		[]string{hubRec.ID, hubRec.ID, ctxRec.ID, ctxRec.ID},
		[]ToolRecommendation{hubRec, ctxRec},
		applier,
	)
	if err != nil {
		t.Fatalf("ApplyToolRecommendations: %v", err)
	}
	if len(undoRec.Steps) != 2 || applier.hubCalls != 1 || applier.ctxCalls != 1 {
		t.Fatalf("expected deduplicated apply (2 steps, 1 call each), got steps=%d hub=%d ctx=%d", len(undoRec.Steps), applier.hubCalls, applier.ctxCalls)
	}
	if !undoRec.Steps[1].PrevBool {
		t.Fatalf("expected real PrevBool=true captured from GetCtxMode, got %+v", undoRec.Steps[1])
	}

	// Unrecognized compressor must return an error.
	badComp := ToolRecommendation{ID: "tooltune:bad:claude", Category: "enable_compressor", SupportLevel: "auto", Compressor: "unknown", CanUndo: true}
	if _, err := ApplyToolRecommendations([]string{badComp.ID}, []ToolRecommendation{badComp}, applier); err == nil {
		t.Fatal("expected error for unrecognized compressor")
	}

	// First undo: step[1] (ctxmode) succeeds, step[0] (mcp_hub) fails.
	applier.ctxCalls = 0
	if _, err := UndoToolAdjustment(undoRec.ID, applier); err == nil {
		t.Fatal("expected partial failure on first undo")
	}
	if applier.ctxCalls != 1 {
		t.Fatalf("expected ctxmode reverted once, got %d", applier.ctxCalls)
	}
	// Retry undo: must NOT re-run step[1] (ctxmode), must complete step[0] (mcp_hub) and mark undone.
	if rec2, err := UndoToolAdjustment(undoRec.ID, applier); err != nil || !rec2.Undone {
		t.Fatalf("retry UndoToolAdjustment failed: rec=%+v err=%v", rec2, err)
	}
	if applier.ctxCalls != 1 {
		t.Fatalf("expected already-undone ctxmode step skipped on retry, got ctxCalls=%d", applier.ctxCalls)
	}
	if applier.mcpHub != false || applier.ctxMode["claude"] != true {
		t.Fatalf("expected hub=false and ctxMode restored to PrevBool=true, got hub=%v ctx=%v", applier.mcpHub, applier.ctxMode["claude"])
	}
}
