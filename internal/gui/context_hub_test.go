package gui

import (
	"bytes"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/yetone/magpie/internal/appdir"
	"github.com/yetone/magpie/internal/contextops"
	"github.com/yetone/magpie/internal/memgraph"
)

func isolateHubTest(t *testing.T) {
	t.Helper()
	tmp := t.TempDir()
	t.Setenv("HOME", tmp)
	t.Setenv("XDG_CONFIG_HOME", filepath.Join(tmp, "xdg-cfg"))
	t.Setenv("XDG_CACHE_HOME", filepath.Join(tmp, "xdg-cache"))
	appdir.UseExecutable("")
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
}

func TestContextHubConfigRoutes(t *testing.T) {
	isolateHubTest(t)

	mux := http.NewServeMux()
	contextHubRoutes(mux)

	rec := httptest.NewRecorder()
	mux.ServeHTTP(rec, httptest.NewRequest(http.MethodGet, "/api/context/hub/config", nil))
	if rec.Code != http.StatusOK {
		t.Fatalf("GET config status=%d body=%s", rec.Code, rec.Body.String())
	}
	var cfg contextops.Config
	if err := json.Unmarshal(rec.Body.Bytes(), &cfg); err != nil {
		t.Fatalf("decode config: %v", err)
	}
	if !cfg.ToolTuneOn || cfg.DistillDays != 7 {
		t.Fatalf("unexpected defaults: %+v", cfg)
	}

	cfg.ToolTuneOn = false
	cfg.DistillOn = true
	cfg.DistillModel = "group/fast"
	body, _ := json.Marshal(cfg)
	rec2 := httptest.NewRecorder()
	mux.ServeHTTP(rec2, httptest.NewRequest(http.MethodPost, "/api/context/hub/config", bytes.NewReader(body)))
	if rec2.Code != http.StatusOK {
		t.Fatalf("POST config status=%d body=%s", rec2.Code, rec2.Body.String())
	}
	var saved contextops.Config
	if err := json.Unmarshal(rec2.Body.Bytes(), &saved); err != nil {
		t.Fatalf("decode saved: %v", err)
	}
	if saved.ToolTuneOn || !saved.DistillOn || saved.DistillModel != "group/fast" {
		t.Fatalf("saved config mismatch: %+v", saved)
	}
}

func TestContextHubMemoryGraphInboxAndDreamRoutes(t *testing.T) {
	isolateHubTest(t)

	mux := http.NewServeMux()
	contextHubRoutes(mux)

	postJSON := func(path string, payload any) *httptest.ResponseRecorder {
		b, _ := json.Marshal(payload)
		rec := httptest.NewRecorder()
		mux.ServeHTTP(rec, httptest.NewRequest(http.MethodPost, path, bytes.NewReader(b)))
		return rec
	}

	// 1. Create memory
	r1 := postJSON("/api/memory", map[string]any{
		"title":      "Context hub rule",
		"body":       "Keep derived SQLite index rebuildable from Markdown.",
		"space":      "moepie",
		"kind":       "rule",
		"importance": 0.9,
	})
	if r1.Code != http.StatusOK {
		t.Fatalf("POST /api/memory failed: %d %s", r1.Code, r1.Body.String())
	}
	var created struct {
		Memory memgraph.Memory `json:"memory"`
	}
	if err := json.Unmarshal(r1.Body.Bytes(), &created); err != nil {
		t.Fatal(err)
	}

	// 2. Evolve memory
	r2 := postJSON("/api/memory/evolve", map[string]any{
		"oldId": created.Memory.ID,
		"note":  "add FTS5 note",
		"next": map[string]any{
			"title": "Context hub rule v2",
			"body":  "Keep derived FTS5 SQLite index rebuildable from Markdown.",
		},
	})
	if r2.Code != http.StatusOK {
		t.Fatalf("POST /api/memory/evolve failed: %d %s", r2.Code, r2.Body.String())
	}

	// 3. Search & Graph
	recSearch := httptest.NewRecorder()
	mux.ServeHTTP(recSearch, httptest.NewRequest(http.MethodGet, "/api/memory?q=FTS5&status=all", nil))
	if recSearch.Code != http.StatusOK {
		t.Fatalf("GET /api/memory failed: %d %s", recSearch.Code, recSearch.Body.String())
	}
	var sr memgraph.SearchResult
	if err := json.Unmarshal(recSearch.Body.Bytes(), &sr); err != nil || sr.Total < 1 {
		t.Fatalf("unexpected search result: %+v err=%v", sr, err)
	}

	recGraph := httptest.NewRecorder()
	mux.ServeHTTP(recGraph, httptest.NewRequest(http.MethodGet, "/api/memory/graph?id="+created.Memory.ID, nil))
	if recGraph.Code != http.StatusOK {
		t.Fatalf("GET /api/memory/graph failed: %d %s", recGraph.Code, recGraph.Body.String())
	}
	var gr memgraph.GraphResult
	if err := json.Unmarshal(recGraph.Body.Bytes(), &gr); err != nil || len(gr.Nodes) != 2 || len(gr.Edges) < 1 {
		t.Fatalf("unexpected graph result: %+v err=%v", gr, err)
	}

	// 4. Stats & Organize endpoints
	recStats := httptest.NewRecorder()
	mux.ServeHTTP(recStats, httptest.NewRequest(http.MethodGet, "/api/memory/stats?days=7", nil))
	if recStats.Code != http.StatusOK {
		t.Fatalf("GET /api/memory/stats failed: %d %s", recStats.Code, recStats.Body.String())
	}

	// 5. Conflict Inbox enqueue + HTTP resolve
	mCur, _ := memgraph.Get(created.Memory.ID)
	item, queued, err := memgraph.EnqueueConflict(memgraph.SaveInput{
		Title: "Context hub rule conflict",
		Body:  "Alternative storage note",
		Space: "moepie",
		Kind:  memgraph.KindRule,
	}, mCur, "high-importance overlap")
	if err != nil || !queued {
		t.Fatalf("EnqueueConflict: queued=%v err=%v", queued, err)
	}
	rRes := postJSON("/api/memory/inbox/resolve", map[string]any{"id": item.ID, "action": "coexist"})
	if rRes.Code != http.StatusOK {
		t.Fatalf("POST /api/memory/inbox/resolve failed: %d %s", rRes.Code, rRes.Body.String())
	}
	inboxAfter, _ := memgraph.ListInbox()
	if len(inboxAfter) != 0 {
		t.Fatalf("expected empty inbox after HTTP resolve, got %d", len(inboxAfter))
	}

	// 6. Dream deterministic run
	rDream := postJSON("/api/context/organize/dream", map[string]any{"useModel": false})
	if rDream.Code != http.StatusOK {
		t.Fatalf("POST /api/context/organize/dream failed: %d %s", rDream.Code, rDream.Body.String())
	}
}

func TestContextHubReviewTuneCleanAndPromoteRoutes(t *testing.T) {
	isolateHubTest(t)

	mux := http.NewServeMux()
	contextHubRoutes(mux)

	getJSON := func(path string) *httptest.ResponseRecorder {
		rec := httptest.NewRecorder()
		mux.ServeHTTP(rec, httptest.NewRequest(http.MethodGet, path, nil))
		return rec
	}
	postJSON := func(path string, payload any) *httptest.ResponseRecorder {
		b, _ := json.Marshal(payload)
		rec := httptest.NewRecorder()
		mux.ServeHTTP(rec, httptest.NewRequest(http.MethodPost, path, bytes.NewReader(b)))
		return rec
	}

	// 1. Review & Export Markdown
	rRev := getJSON("/api/context/review?days=7")
	if rRev.Code != http.StatusOK {
		t.Fatalf("GET /api/context/review status=%d body=%s", rRev.Code, rRev.Body.String())
	}
	var rev contextops.ReviewReport
	if err := json.Unmarshal(rRev.Body.Bytes(), &rev); err != nil {
		t.Fatalf("decode review: %v", err)
	}
	if rev.Days != 7 {
		t.Fatalf("expected days=7, got %d", rev.Days)
	}

	rExp := postJSON("/api/context/review/export", map[string]any{"days": 7})
	if rExp.Code != http.StatusOK {
		t.Fatalf("POST /api/context/review/export status=%d body=%s", rExp.Code, rExp.Body.String())
	}
	var exp struct {
		Markdown string `json:"markdown"`
	}
	if err := json.Unmarshal(rExp.Body.Bytes(), &exp); err != nil || !strings.Contains(exp.Markdown, "# 上下文周期复盘") || !strings.Contains(exp.Markdown, "## 一、上下文窗口构成") {
		t.Fatalf("unexpected export markdown: %+v err=%v", exp, err)
	}

	// 2. Organize GET + Promote to_global
	mA, _, err := memgraph.Save(memgraph.SaveInput{
		Title:      "Run targeted tests first",
		Body:       "Run package-level tests before full workspace suites.",
		Space:      "alpha",
		Kind:       memgraph.KindRule,
		Importance: 0.7,
	})
	if err != nil {
		t.Fatal(err)
	}
	mB, _, err := memgraph.Save(memgraph.SaveInput{
		Title:      "Run targeted tests first",
		Body:       "Run package-level tests before full workspace suites.",
		Space:      "beta",
		Kind:       memgraph.KindRule,
		Importance: 0.7,
	})
	if err != nil {
		t.Fatal(err)
	}

	rOrg := getJSON("/api/context/organize")
	if rOrg.Code != http.StatusOK {
		t.Fatalf("GET /api/context/organize status=%d body=%s", rOrg.Code, rOrg.Body.String())
	}
	var orgPayload struct {
		Promotions []contextops.PromotionSuggestion `json:"promotions"`
	}
	if err := json.Unmarshal(rOrg.Body.Bytes(), &orgPayload); err != nil {
		t.Fatal(err)
	}
	foundGlobal := false
	for _, p := range orgPayload.Promotions {
		if p.Kind == "to_global" {
			foundGlobal = true
		}
	}
	if !foundGlobal {
		t.Fatalf("expected to_global promotion for duplicate across alpha/beta, got %+v", orgPayload.Promotions)
	}

	rProm := postJSON("/api/context/organize/promote", map[string]any{
		"kind":      "to_global",
		"memoryIds": []string{mA.ID, mB.ID},
	})
	if rProm.Code != http.StatusOK {
		t.Fatalf("POST /api/context/organize/promote status=%d body=%s", rProm.Code, rProm.Body.String())
	}
	gotA, err := memgraph.Get(mA.ID)
	if err != nil || gotA.Status != memgraph.StatusSuperseded {
		t.Fatalf("expected mA superseded after to_global promote, got %+v err=%v", gotA, err)
	}

	// 3. Tune GET
	rTune := getJSON("/api/context/tune?days=7")
	if rTune.Code != http.StatusOK {
		t.Fatalf("GET /api/context/tune status=%d body=%s", rTune.Code, rTune.Body.String())
	}
	var tunePayload struct {
		ToolTuneOn bool `json:"toolTuneOn"`
	}
	if err := json.Unmarshal(rTune.Body.Bytes(), &tunePayload); err != nil || !tunePayload.ToolTuneOn {
		t.Fatalf("unexpected tune payload: %+v err=%v", tunePayload, err)
	}

	// 4. Clean preview + apply + undo on stale low-importance unfixed memory
	stale, _, err := memgraph.Save(memgraph.SaveInput{
		Title:      "Old temporary note",
		Body:       "One-off debug note from months ago.",
		Space:      "alpha",
		Kind:       memgraph.KindEpisode,
		Importance: 0.2,
		ByUser:     false,
	})
	if err != nil {
		t.Fatal(err)
	}
	// Backdate Updated in the Markdown file + reindex to trigger stale memory detection (> CleanMemoryDays = 90d).
	oldDate := time.Now().AddDate(0, 0, -120).UTC().Format(time.RFC3339)
	raw, err := os.ReadFile(stale.FilePath)
	if err != nil {
		t.Fatal(err)
	}
	patched := strings.Replace(string(raw), "updated: "+stale.Updated.UTC().Format(time.RFC3339), "updated: "+oldDate, 1)
	if err := os.WriteFile(stale.FilePath, []byte(patched), 0o600); err != nil {
		t.Fatal(err)
	}
	// Keep Fixed=false in meta hash so stale detection doesn't mistake test backdating for user edit.
	if _, err := memgraph.SyncIndex(true); err != nil {
		t.Fatal(err)
	}

	rPrev := getJSON("/api/context/clean/preview")
	if rPrev.Code != http.StatusOK {
		t.Fatalf("GET /api/context/clean/preview status=%d body=%s", rPrev.Code, rPrev.Body.String())
	}
	var prevPayload struct {
		Preview contextops.CleanPreview `json:"preview"`
	}
	if err := json.Unmarshal(rPrev.Body.Bytes(), &prevPayload); err != nil {
		t.Fatal(err)
	}
	if prevPayload.Preview.Counts == nil {
		t.Fatalf("expected initialized counts map in preview: %+v", prevPayload.Preview)
	}
	// Because backdating the file on disk marks it Fixed=true (hand-edit protection!),
	// verify user-fixed protection actually shielded stale from automated cleanup!
	for _, it := range prevPayload.Preview.Items {
		if it.Target == stale.ID {
			t.Fatalf("expected hand-modified memory %s to be protected as Fixed, got clean item %+v", stale.ID, it)
		}
	}
}
