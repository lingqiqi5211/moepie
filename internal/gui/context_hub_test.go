package gui

import (
	"bytes"
	"crypto/sha256"
	"encoding/hex"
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
	"github.com/yetone/magpie/internal/library"
	"github.com/yetone/magpie/internal/memgraph"
)

func isolateHubTest(t *testing.T) string {
	t.Helper()
	tmp := t.TempDir()
	t.Setenv("HOME", tmp)
	t.Setenv("USERPROFILE", tmp)
	t.Setenv("XDG_CONFIG_HOME", filepath.Join(tmp, "xdg-cfg"))
	t.Setenv("XDG_CACHE_HOME", filepath.Join(tmp, "xdg-cache"))
	t.Setenv("APPDATA", filepath.Join(tmp, "appdata"))
	t.Setenv("LOCALAPPDATA", filepath.Join(tmp, "localappdata"))
	t.Setenv("PATH", filepath.Join(tmp, "empty-bin"))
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
	return tmp
}

func replaceUpdatedLine(raw, newDate string) (string, bool) {
	lines := strings.Split(raw, "\n")
	for i, l := range lines {
		if strings.HasPrefix(l, "updated:") {
			lines[i] = `updated: "` + newDate + `"`
			return strings.Join(lines, "\n"), true
		}
	}
	return raw, false
}

// backdateUnfixedMemory rewrites updated in m.FilePath and syncs meta.json's
// fileHashes entry so scanAllUnlocked keeps Fixed=false (simulating an old
// machine-managed memory rather than an external hand edit).
func backdateUnfixedMemory(t *testing.T, m *memgraph.Memory, daysAgo int) {
	t.Helper()
	oldDate := time.Now().AddDate(0, 0, -daysAgo).UTC().Format(time.RFC3339)
	raw, err := os.ReadFile(m.FilePath)
	if err != nil {
		t.Fatal(err)
	}
	patched, ok := replaceUpdatedLine(string(raw), oldDate)
	if !ok {
		t.Fatalf("failed to replace updated timestamp in %s:\n%s", m.FilePath, string(raw))
	}
	if err := os.WriteFile(m.FilePath, []byte(patched), 0o600); err != nil {
		t.Fatal(err)
	}
	sum := sha256.Sum256([]byte(patched))
	metaFile := filepath.Join(memgraph.MemoryDir(), "meta.json")
	mb, err := os.ReadFile(metaFile)
	if err != nil {
		t.Fatal(err)
	}
	var meta map[string]any
	if err := json.Unmarshal(mb, &meta); err != nil {
		t.Fatal(err)
	}
	hashes, _ := meta["fileHashes"].(map[string]any)
	if hashes == nil {
		hashes = map[string]any{}
	}
	hashes[m.ID] = hex.EncodeToString(sum[:])
	meta["fileHashes"] = hashes
	out, err := json.MarshalIndent(meta, "", "  ")
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(metaFile, append(out, '\n'), 0o600); err != nil {
		t.Fatal(err)
	}
	if _, err := memgraph.SyncIndex(true); err != nil {
		t.Fatal(err)
	}
}

func TestContextHubConfigRoutes(t *testing.T) {
	isolateHubTest(t)

	mux := http.NewServeMux()
	contextHubRoutes(mux, nil)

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
	contextHubRoutes(mux, nil)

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
	contextHubRoutes(mux, nil)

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

	// 4. Clean preview + apply + undo on an unfixed stale superseded memory,
	// plus Fixed protection on both Preview and Undo.
	stale, _, err := memgraph.Save(memgraph.SaveInput{
		Title:      "Old temporary note",
		Body:       "One-off debug note from months ago.",
		Space:      "alpha",
		Kind:       memgraph.KindEpisode,
		Status:     memgraph.StatusSuperseded,
		Importance: 0.2,
		ByUser:     false,
	})
	if err != nil {
		t.Fatal(err)
	}
	backdateUnfixedMemory(t, stale, 120)

	// Also create a hand-edited superseded memory to verify Fixed excludes it from preview.
	handFixed, _, err := memgraph.Save(memgraph.SaveInput{
		Title:      "Hand edited old note",
		Body:       "User edited this file directly on disk.",
		Space:      "alpha",
		Kind:       memgraph.KindEpisode,
		Status:     memgraph.StatusSuperseded,
		Importance: 0.2,
		ByUser:     false,
	})
	if err != nil {
		t.Fatal(err)
	}
	oldDate := time.Now().AddDate(0, 0, -120).UTC().Format(time.RFC3339)
	rawFixed, err := os.ReadFile(handFixed.FilePath)
	if err != nil {
		t.Fatal(err)
	}
	patchedFixed, ok := replaceUpdatedLine(string(rawFixed), oldDate)
	if !ok {
		t.Fatalf("failed to replace updated timestamp in %s", handFixed.FilePath)
	}
	if err := os.WriteFile(handFixed.FilePath, []byte(patchedFixed), 0o600); err != nil {
		t.Fatal(err)
	}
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
	staleItemID := ""
	for _, it := range prevPayload.Preview.Items {
		if it.Target == handFixed.ID {
			t.Fatalf("expected hand-modified memory %s to be protected as Fixed, got clean item %+v", handFixed.ID, it)
		}
		if it.Target == stale.ID {
			staleItemID = it.ID
		}
	}
	if staleItemID == "" {
		t.Fatalf("expected unfixed stale superseded memory %s in clean preview, got items=%+v", stale.ID, prevPayload.Preview.Items)
	}

	// Apply clean -> archives stale memory and returns non-null undo array.
	rApply := postJSON("/api/context/clean/apply", map[string]any{"ids": []string{staleItemID}})
	if rApply.Code != http.StatusOK {
		t.Fatalf("POST /api/context/clean/apply status=%d body=%s", rApply.Code, rApply.Body.String())
	}
	if bytes.Contains(rApply.Body.Bytes(), []byte(`"undo":null`)) {
		t.Fatalf("expected non-null undo array from clean/apply: %s", rApply.Body.String())
	}
	var applyPayload struct {
		Applied contextops.UndoRecord `json:"applied"`
	}
	if err := json.Unmarshal(rApply.Body.Bytes(), &applyPayload); err != nil || applyPayload.Applied.ID == "" {
		t.Fatalf("decode clean/apply response: %+v err=%v", applyPayload, err)
	}
	archivedMem, err := memgraph.Get(stale.ID)
	if err != nil || archivedMem.Status != memgraph.StatusArchived {
		t.Fatalf("expected stale memory archived after clean/apply, got %+v err=%v", archivedMem, err)
	}

	// Undo clean -> restores unfixed archived memory back to superseded.
	rUndo := postJSON("/api/context/clean/undo", map[string]any{"id": applyPayload.Applied.ID})
	if rUndo.Code != http.StatusOK {
		t.Fatalf("POST /api/context/clean/undo status=%d body=%s", rUndo.Code, rUndo.Body.String())
	}
	if bytes.Contains(rUndo.Body.Bytes(), []byte(`"undo":null`)) {
		t.Fatalf("expected non-null undo array from clean/undo: %s", rUndo.Body.String())
	}
	restoredMem, err := memgraph.Get(stale.ID)
	if err != nil || restoredMem.Status != memgraph.StatusSuperseded {
		t.Fatalf("expected stale memory restored to superseded after clean/undo, got %+v err=%v", restoredMem, err)
	}

	// Verify Undo does NOT clobber a memory the user manually pinned/unarchived after clean.
	backdateUnfixedMemory(t, restoredMem, 120)
	rApply2 := postJSON("/api/context/clean/apply", map[string]any{"ids": []string{staleItemID}})
	if rApply2.Code != http.StatusOK {
		t.Fatalf("second clean/apply status=%d body=%s", rApply2.Code, rApply2.Body.String())
	}
	var applyPayload2 struct {
		Applied contextops.UndoRecord `json:"applied"`
	}
	if err := json.Unmarshal(rApply2.Body.Bytes(), &applyPayload2); err != nil {
		t.Fatal(err)
	}
	if _, _, err := memgraph.Save(memgraph.SaveInput{
		ID:     stale.ID,
		Title:  stale.Title,
		Body:   "User manually revived and fixed this note.",
		Status: memgraph.StatusActive,
		ByUser: true,
	}); err != nil {
		t.Fatal(err)
	}
	rUndo2 := postJSON("/api/context/clean/undo", map[string]any{"id": applyPayload2.Applied.ID})
	if rUndo2.Code != http.StatusOK {
		t.Fatalf("second clean/undo status=%d body=%s", rUndo2.Code, rUndo2.Body.String())
	}
	afterProtectedUndo, err := memgraph.Get(stale.ID)
	if err != nil || afterProtectedUndo.Status != memgraph.StatusActive || !afterProtectedUndo.Fixed {
		t.Fatalf("expected user-fixed memory not to be clobbered by clean/undo, got %+v err=%v", afterProtectedUndo, err)
	}
}

func TestContextHubValidationSecurityAndIdempotency(t *testing.T) {
	tmp := isolateHubTest(t)

	localMux := http.NewServeMux()
	contextHubRoutes(localMux, nil)

	webMux := http.NewServeMux()
	contextHubRoutes(webMux, webHost{})

	postRaw := func(mux *http.ServeMux, path, raw string) *httptest.ResponseRecorder {
		rec := httptest.NewRecorder()
		mux.ServeHTTP(rec, httptest.NewRequest(http.MethodPost, path, strings.NewReader(raw)))
		return rec
	}

	// 1. Malformed JSON must return HTTP 400 (never silently execute defaults).
	for _, ep := range []string{
		"/api/context/clean/undo",
		"/api/context/tune/undo",
		"/api/context/organize/dream/undo",
		"/api/context/organize/distill",
		"/api/context/organize/dream",
		"/api/context/review/export",
	} {
		rec := postRaw(localMux, ep, "{malformed")
		if rec.Code != http.StatusBadRequest {
			t.Fatalf("POST %s with malformed JSON: expected 400, got %d body=%s", ep, rec.Code, rec.Body.String())
		}
	}

	// 2. Oversized POST body (> 2 MiB) must be rejected.
	hugeBody := `{"title":"x","body":"` + strings.Repeat("a", (2<<20)+1024) + `"}`
	recHuge := postRaw(localMux, "/api/memory", hugeBody)
	if recHuge.Code != http.StatusBadRequest {
		t.Fatalf("POST /api/memory oversized body: expected 400, got %d body=%s", recHuge.Code, recHuge.Body.String())
	}

	// 3. Web-mode memoryDir change & custom host import path must be rejected (HTTP 403).
	customDir := filepath.Join(tmp, "custom-mem")
	cfgBytes, _ := json.Marshal(contextops.Config{MemoryDir: customDir, ToolTuneOn: true})
	recWebCfg := postRaw(webMux, "/api/context/hub/config", string(cfgBytes))
	if recWebCfg.Code != http.StatusForbidden {
		t.Fatalf("web POST /api/context/hub/config changing memoryDir: expected 403, got %d body=%s", recWebCfg.Code, recWebCfg.Body.String())
	}
	// Keeping memoryDir unchanged in web mode still succeeds.
	sameCfgBytes, _ := json.Marshal(contextops.Config{ToolTuneOn: false})
	recWebSame := postRaw(webMux, "/api/context/hub/config", string(sameCfgBytes))
	if recWebSame.Code != http.StatusOK {
		t.Fatalf("web POST /api/context/hub/config keeping memoryDir unchanged: expected 200, got %d body=%s", recWebSame.Code, recWebSame.Body.String())
	}
	// Web-mode import with explicit host path rejected.
	impBytes, _ := json.Marshal(map[string]string{"kind": "markdown", "path": customDir})
	recWebImp := postRaw(webMux, "/api/memory/import", string(impBytes))
	if recWebImp.Code != http.StatusForbidden {
		t.Fatalf("web POST /api/memory/import with host path: expected 403, got %d body=%s", recWebImp.Code, recWebImp.Body.String())
	}

	// Local-mode memoryDir validation: reject relative, root, and '..' traversal; accept clean absolute subdir.
	rootPath := filepath.VolumeName(tmp) + string(filepath.Separator)
	for _, badDir := range []string{"relative/path", rootPath, filepath.Join(tmp, "a") + "/../b"} {
		b, _ := json.Marshal(contextops.Config{MemoryDir: badDir})
		rec := postRaw(localMux, "/api/context/hub/config", string(b))
		if rec.Code != http.StatusBadRequest {
			t.Fatalf("local POST /api/context/hub/config bad memoryDir %q: expected 400, got %d body=%s", badDir, rec.Code, rec.Body.String())
		}
	}
	recLocalOK := postRaw(localMux, "/api/context/hub/config", string(cfgBytes))
	if recLocalOK.Code != http.StatusOK {
		t.Fatalf("local POST /api/context/hub/config valid memoryDir: expected 200, got %d body=%s", recLocalOK.Code, recLocalOK.Body.String())
	}

	// 4. Promote to_instruction repeated clicks must be idempotent (no duplicate bullets).
	memInstr, _, err := memgraph.Save(memgraph.SaveInput{
		Title:  "Always run targeted tests",
		Body:   "Verify modified packages before opening PR.",
		Space:  "moepie",
		Kind:   memgraph.KindRule,
		ByUser: true,
	})
	if err != nil {
		t.Fatal(err)
	}
	promBody, _ := json.Marshal(map[string]any{
		"kind":      "to_instruction",
		"memoryIds": []string{memInstr.ID},
	})
	rInstr1 := postRaw(localMux, "/api/context/organize/promote", string(promBody))
	if rInstr1.Code != http.StatusOK {
		t.Fatalf("first to_instruction promote failed: %d %s", rInstr1.Code, rInstr1.Body.String())
	}
	rInstr2 := postRaw(localMux, "/api/context/organize/promote", string(promBody))
	if rInstr2.Code != http.StatusOK {
		t.Fatalf("second to_instruction promote failed: %d %s", rInstr2.Code, rInstr2.Body.String())
	}
	var dupResp struct {
		Duplicate bool `json:"duplicate"`
	}
	if err := json.Unmarshal(rInstr2.Body.Bytes(), &dupResp); err != nil || !dupResp.Duplicate {
		t.Fatalf("expected duplicate=true on repeated to_instruction promote, got %s err=%v", rInstr2.Body.String(), err)
	}
	iv, err := library.ReadInstructions()
	if err != nil {
		t.Fatalf("ReadInstructions: %v", err)
	}
	bullet := "- **Always run targeted tests**: Verify modified packages before opening PR."
	if cnt := strings.Count(iv.Shared, bullet); cnt != 1 {
		t.Fatalf("expected bullet exactly once in shared instructions, got %d:\n%s", cnt, iv.Shared)
	}

	// 5. Promote to_global must NOT supersede a Fixed secondary memory.
	unfixedMem, _, err := memgraph.Save(memgraph.SaveInput{
		Title:      "Shared convention",
		Body:       "Use structured logging.",
		Space:      "svc-a",
		Kind:       memgraph.KindRule,
		Importance: 0.7,
		ByUser:     false,
	})
	if err != nil {
		t.Fatal(err)
	}
	fixedSecondary, _, err := memgraph.Save(memgraph.SaveInput{
		Title:      "Shared convention",
		Body:       "Use structured logging with trace IDs.",
		Space:      "svc-b",
		Kind:       memgraph.KindRule,
		Importance: 0.7,
		ByUser:     true, // Fixed == true
	})
	if err != nil {
		t.Fatal(err)
	}
	promGlobalBody, _ := json.Marshal(map[string]any{
		"kind":      "to_global",
		"memoryIds": []string{unfixedMem.ID, fixedSecondary.ID},
	})
	rGlob := postRaw(localMux, "/api/context/organize/promote", string(promGlobalBody))
	if rGlob.Code != http.StatusOK {
		t.Fatalf("to_global promote failed: %d %s", rGlob.Code, rGlob.Body.String())
	}
	if gotUnfixed, err := memgraph.Get(unfixedMem.ID); err != nil || gotUnfixed.Status != memgraph.StatusSuperseded {
		t.Fatalf("expected unfixed memory superseded, got %+v err=%v", gotUnfixed, err)
	}
	if gotFixed, err := memgraph.Get(fixedSecondary.ID); err != nil || gotFixed.Status != memgraph.StatusActive {
		t.Fatalf("expected fixed secondary memory to remain active, got %+v err=%v", gotFixed, err)
	}

	// 6. Distill without a locally served gateway returns a clear error instead of starting a doomed batch.
	rNoGW := postRaw(localMux, "/api/context/organize/distill", `{}`)
	if rNoGW.Code != http.StatusBadRequest || !strings.Contains(rNoGW.Body.String(), "gateway") {
		t.Fatalf("expected clear gateway error on distill without served gateway, got %d body=%s", rNoGW.Code, rNoGW.Body.String())
	}
}
