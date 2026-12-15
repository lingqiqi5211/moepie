package memgraph

import (
	"context"
	"database/sql"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/yetone/magpie/internal/contextops"
	_ "modernc.org/sqlite"
)

func isolateMemGraph(t *testing.T) string {
	t.Helper()
	tmp := t.TempDir()
	oldDir, oldCache := DirOverride, CacheDirOverride
	oldCfg, oldOpsCache := contextops.ConfigDir, contextops.CacheDir
	DirOverride = func() string { return filepath.Join(tmp, "memory") }
	CacheDirOverride = func() string { return filepath.Join(tmp, "cache") }
	contextops.ConfigDir = func() string { return filepath.Join(tmp, "contextops") }
	contextops.CacheDir = func() string { return filepath.Join(tmp, "cache") }
	t.Cleanup(func() {
		DirOverride, CacheDirOverride = oldDir, oldCache
		contextops.ConfigDir, contextops.CacheDir = oldCfg, oldOpsCache
	})
	return tmp
}

func TestSaveSearchReindexAndGraphTraversal(t *testing.T) {
	isolateMemGraph(t)

	m1, added, err := Save(SaveInput{
		Title:      "Moepie 分支策略",
		Body:       "上游改动必须选择性 cherry-pick，禁止直接 merge。",
		Space:      "moepie",
		Kind:       KindRule,
		Tags:       []string{"git", "fork"},
		Importance: 0.9,
		ByUser:     true,
	})
	if err != nil || !added {
		t.Fatalf("Save m1: added=%v err=%v", added, err)
	}

	// Evolve m1 -> m2
	m2, old1, err := Evolve(m1.ID, SaveInput{
		Title:      "Moepie 分支与插件隔离策略",
		Body:       "上游选择性 cherry-pick；新增上下文工作台走独立插件包避免冲突。",
		Space:      "moepie",
		Kind:       KindRule,
		Importance: 0.95,
		ByUser:     true,
	}, "新增插件隔离约束")
	if err != nil {
		t.Fatalf("Evolve: %v", err)
	}
	if old1.Status != StatusSuperseded {
		t.Fatalf("expected old1 superseded, got %s", old1.Status)
	}

	m3, _, err := Save(SaveInput{
		Title:  "SQLite 派生索引重建规则",
		Body:   "index.sqlite 随时可删除并从 Markdown 真源全量重建。",
		Space:  "moepie",
		Kind:   KindFact,
		ByUser: true,
	})
	if err != nil {
		t.Fatalf("Save m3: %v", err)
	}
	if _, err := AddLink(m2.ID, m3.ID, RelRelates, "共享持久化规范"); err != nil {
		t.Fatalf("AddLink: %v", err)
	}

	// Chinese + English FTS5 search
	res, err := Search(SearchQuery{Text: "上下文 插件", Space: "moepie", WithLinks: true, TrackUse: true})
	if err != nil {
		t.Fatalf("Search CJK: %v", err)
	}
	if len(res.Hits) == 0 || res.Hits[0].Memory.ID != m2.ID {
		t.Fatalf("expected m2 as top CJK hit, got %+v", res.Hits)
	}
	if len(res.Hits[0].DirectLinks) < 2 {
		t.Fatalf("expected direct links on m2, got %+v", res.Hits[0].DirectLinks)
	}

	// Delete index.sqlite and confirm full lossless rebuild from Markdown
	if err := os.Remove(IndexPath()); err != nil {
		t.Fatalf("remove index.sqlite: %v", err)
	}
	st, err := Reindex()
	if err != nil {
		t.Fatalf("Reindex: %v", err)
	}
	if st.Total != 3 {
		t.Fatalf("expected 3 memories rebuilt, got %+v", st)
	}

	// Multi-hop graph traversal from m1 should reach m2 and m3 at depth 2.
	gr, err := TraverseGraph(m1.ID, "", 2)
	if err != nil {
		t.Fatalf("TraverseGraph: %v", err)
	}
	if len(gr.Nodes) != 3 || len(gr.Edges) < 3 {
		t.Fatalf("expected 3 nodes and >=3 edges in subgraph, got nodes=%d edges=%d", len(gr.Nodes), len(gr.Edges))
	}

	sv, err := Stats(7)
	if err != nil {
		t.Fatalf("Stats: %v", err)
	}
	if sv.TotalActive != 2 || sv.TotalSuperseded != 1 || sv.TotalEdges < 3 {
		t.Fatalf("unexpected stats: %+v", sv)
	}
}

func TestHandEditProtectionAndBrokenFilePreservation(t *testing.T) {
	isolateMemGraph(t)

	// Machine-created mutable memory
	m, _, err := Save(SaveInput{
		Title:      "Build timeout",
		Body:       "Run go test with -timeout 2m.",
		Space:      "moepie",
		Kind:       KindProcedure,
		Importance: 0.5,
		Origin:     OriginDistilled,
		ByUser:     false,
	})
	if err != nil {
		t.Fatalf("Save: %v", err)
	}
	if m.Fixed {
		t.Fatal("expected machine memory not fixed initially")
	}

	// Simulate user editing the Markdown file directly on disk.
	raw, err := os.ReadFile(m.FilePath)
	if err != nil {
		t.Fatalf("read md: %v", err)
	}
	edited := strings.ReplaceAll(string(raw), "-timeout 2m", "-timeout 5m (user tuned)")
	if err := os.WriteFile(m.FilePath, []byte(edited), 0o600); err != nil {
		t.Fatalf("write hand edit: %v", err)
	}

	got, err := Get(m.ID)
	if err != nil {
		t.Fatalf("Get after hand edit: %v", err)
	}
	if !got.Fixed || got.Origin != OriginUser {
		t.Fatalf("hand edit must auto-promote to fixed+user: %+v", got)
	}

	// Machine overwrite must now be refused.
	if _, _, err := Save(SaveInput{ID: m.ID, Title: "Overwritten", Body: "bad", ByUser: false}); err == nil {
		t.Fatal("expected machine save to refuse overwriting hand-edited memory")
	}
	// Machine status change must skip fixed memory.
	if n, err := SetStatus([]string{m.ID}, StatusArchived, false); err != nil || n != 0 {
		t.Fatalf("expected machine archive to skip fixed item: n=%d err=%v", n, err)
	}

	// Place a corrupted YAML file and verify SyncIndex skips it without deleting/overwriting it.
	badPath := filepath.Join(MemoryDir(), "moepie", "corrupt.md")
	badContent := "---\nid: [broken yaml\n"
	if err := os.WriteFile(badPath, []byte(badContent), 0o600); err != nil {
		t.Fatalf("write corrupt file: %v", err)
	}
	st, err := SyncIndex(false)
	if err != nil {
		t.Fatalf("SyncIndex with corrupt file: %v", err)
	}
	if len(st.Broken) != 1 {
		t.Fatalf("expected 1 broken file reported, got %+v", st.Broken)
	}
	after, _ := os.ReadFile(badPath)
	if string(after) != badContent {
		t.Fatal("corrupt file was unexpectedly modified")
	}
}

func TestDistillFourWayAdjudicationAndInboxResolution(t *testing.T) {
	isolateMemGraph(t)

	// 1. Existing high-importance fixed rule (must trigger CONFLICT -> Inbox)
	fixedRule, _, err := Save(SaveInput{
		Title:      "Release test policy",
		Body:       "Always run full regression suite before release.",
		Space:      GlobalSpace,
		Kind:       KindRule,
		Importance: 0.9,
		ByUser:     true,
	})
	if err != nil {
		t.Fatalf("save fixed rule: %v", err)
	}

	// 2. Existing mutable fact (should auto EVOLVE)
	mutableFact, _, err := Save(SaveInput{
		Title:      "Local gateway port",
		Body:       "Default local gateway port is 3425.",
		Space:      "moepie",
		Kind:       KindFact,
		Importance: 0.5,
		Origin:     OriginDistilled,
		ByUser:     false,
	})
	if err != nil {
		t.Fatalf("save mutable fact: %v", err)
	}

	fakeComplete := func(_ context.Context, _, _, _, _ string) (string, error) {
		return `[
			{"action":"ADD","title":"Release test policy","body":"For docs-only edits run lightweight verification before release.","kind":"rule","importance":0.85,"target_id":"` + fixedRule.ID + `","source_quote":"for docs-only edits run lightweight verification","reason":"refines release rule"},
			{"action":"EVOLVE","title":"Local gateway port","body":"Local gateway runs on port 3425 and web UI on 3430.","kind":"fact","importance":0.6,"target_id":"` + mutableFact.ID + `","source_quote":"web UI on 3430","reason":"adds web port"},
			{"action":"ADD","title":"Worktree scratch path","body":"Use isolated worktrees for feature branches.","kind":"preference","importance":0.65,"source_quote":"use isolated worktrees for feature branches"},
			{"action":"ADD","title":"Hallucinated assistant prompt","body":"Always say hello","kind":"rule","importance":0.7,"source_quote":"this quote never existed in user text"}
		]`, nil
	}

	out, err := DistillSession(
		context.Background(),
		DistillSessionInput{
			SessionRef: "claude:ses-42",
			Space:      "moepie",
			UserText:   "Please remember: for docs-only edits run lightweight verification. Also web UI on 3430, and always use isolated worktrees for feature branches.",
			Transcript: "User: Please remember: for docs-only edits run lightweight verification. Also web UI on 3430, and always use isolated worktrees for feature branches.\nAssistant: Got it.",
			Modified:   time.Now(),
		},
		"group/cheap",
		"",
		fakeComplete,
		nil,
	)
	if err != nil {
		t.Fatalf("DistillSession: %v", err)
	}
	if out.Conflicts != 1 || out.Evolved != 1 || out.Added != 1 || out.Skipped != 1 {
		t.Fatalf("expected 1 conflict, 1 evolved, 1 added, 1 skipped (hallucinated quote); got %+v", out)
	}

	// Fixed rule must still be active and untouched until human resolves inbox.
	stillFixed, err := Get(fixedRule.ID)
	if err != nil || stillFixed.Status != StatusActive {
		t.Fatalf("fixed rule should remain active before review: %+v err=%v", stillFixed, err)
	}

	inbox, err := ListInbox()
	if err != nil || len(inbox) != 1 {
		t.Fatalf("expected 1 inbox conflict, got %+v err=%v", inbox, err)
	}

	// Human resolves conflict via "evolve".
	res, err := ResolveInbox(inbox[0].ID, "evolve", nil)
	if err != nil {
		t.Fatalf("ResolveInbox: %v", err)
	}
	if res.Created == nil || res.Updated == nil || res.Updated.Status != StatusSuperseded {
		t.Fatalf("unexpected resolve result: %+v", res)
	}
	inboxAfter, _ := ListInbox()
	if len(inboxAfter) != 0 {
		t.Fatalf("expected empty inbox after resolve, got %d", len(inboxAfter))
	}
}

func TestBucketDreamAndUndoPreservesFixed(t *testing.T) {
	isolateMemGraph(t)

	fixed := true
	mutable := false
	keep, _, _ := Save(SaveInput{
		Title: "Prefer concise error logs",
		Body:  "Prefer concise structured error logs in production services",
		Space: "global", Kind: KindPreference, Fixed: &fixed, Origin: OriginUser, ByUser: true,
	})
	dup, _, _ := Save(SaveInput{
		Title: "Prefer concise error logs",
		Body:  "Prefer concise structured error logs in production services!",
		Space: "global", Kind: KindPreference, Fixed: &mutable, Origin: OriginDistilled, ByUser: false,
	})

	keepBefore, err := os.ReadFile(keep.FilePath)
	if err != nil {
		t.Fatal(err)
	}

	dr, err := RunDream(context.Background(), "", "", nil, nil, 30)
	if err != nil {
		t.Fatalf("RunDream: %v", err)
	}
	if dr.Merged != 1 || dr.UndoID == "" {
		t.Fatalf("expected 1 merge with undo ID, got %+v", dr)
	}
	keepAfter, err := os.ReadFile(keep.FilePath)
	if err != nil {
		t.Fatal(err)
	}
	if string(keepBefore) != string(keepAfter) {
		t.Fatalf("RunDream mutated fixed keeper file on disk!\nbefore:\n%s\nafter:\n%s", keepBefore, keepAfter)
	}
	gotKeep, _ := Get(keep.ID)
	gotDup, _ := Get(dup.ID)
	if gotKeep.Status != StatusActive || gotDup.Status != StatusSuperseded {
		t.Fatalf("unexpected statuses after dream: keep=%s dup=%s", gotKeep.Status, gotDup.Status)
	}

	// One-click Undo must restore dup to active.
	if _, err := UndoDream(dr.UndoID); err != nil {
		t.Fatalf("UndoDream: %v", err)
	}
	gotDupAfter, _ := Get(dup.ID)
	if gotDupAfter.Status != StatusActive {
		t.Fatalf("expected dup restored to active after undo, got %s", gotDupAfter.Status)
	}
}

func TestMemoryIDValidationAndPrefixSafety(t *testing.T) {
	isolateMemGraph(t)

	// Path traversal IDs must be rejected on Save.
	if _, _, err := Save(SaveInput{ID: "../../pwn", Title: "Bad", Body: "Bad", Space: "global", ByUser: true}); err == nil {
		t.Fatal("expected Save to reject traversal ID")
	}

	m1, _, err := Save(SaveInput{ID: "shared_aaa", Title: "One", Body: "First body", Space: "global", ByUser: true})
	if err != nil {
		t.Fatal(err)
	}
	if _, _, err := Save(SaveInput{ID: "shared_bbb", Title: "Two", Body: "Second body", Space: "global", ByUser: true}); err != nil {
		t.Fatal(err)
	}

	// Traversal ID on Evolve must be rejected.
	if _, _, err := Evolve(m1.ID, SaveInput{ID: "../escape", Title: "Bad v2", Body: "Bad", ByUser: true}, ""); err == nil {
		t.Fatal("expected Evolve to reject traversal ID")
	}

	// Empty ID must be rejected without mutating anything.
	if _, err := Remove([]string{""}, true); err == nil {
		t.Fatal("expected Remove with empty ID to fail")
	}
	if _, err := SetStatus([]string{""}, StatusArchived, true); err == nil {
		t.Fatal("expected SetStatus with empty ID to fail")
	}

	// Ambiguous prefix must be rejected without mutating anything.
	if _, err := Remove([]string{"shared_"}, true); err == nil {
		t.Fatal("expected Remove with ambiguous prefix to fail")
	}
	all, err := All()
	if err != nil || len(all) != 2 {
		t.Fatalf("expected both memories untouched after rejected mutations, got %d err=%v", len(all), err)
	}
}

func TestImportClaudeMemReadOnlyAndMarkdownDir(t *testing.T) {
	tmp := isolateMemGraph(t)

	// Create a synthetic claude-mem SQLite DB in WAL mode.
	srcDB := filepath.Join(tmp, "claude-mem.db")
	db, err := sql.Open("sqlite", srcDB+"?_pragma=journal_mode(WAL)")
	if err != nil {
		t.Fatalf("open synthetic db: %v", err)
	}
	_, err = db.Exec(`
		CREATE TABLE observations (id INTEGER PRIMARY KEY, title TEXT, narrative TEXT, project TEXT, type TEXT, session_id TEXT);
		INSERT INTO observations(title, narrative, project, type, session_id)
		VALUES ('Use Go 1.26', 'Build with GOTOOLCHAIN=local in WSL.', '/work/moepie', 'fact', 'ses-1');
	`)
	if err != nil {
		t.Fatalf("seed db: %v", err)
	}
	db.Close()

	rep, err := ImportClaudeMem(srcDB)
	if err != nil {
		t.Fatalf("ImportClaudeMem: %v", err)
	}
	if rep.Imported != 1 {
		t.Fatalf("expected 1 imported from claude-mem, got %+v", rep)
	}
	// Re-importing same DB must deduplicate.
	rep2, err := ImportClaudeMem(srcDB)
	if err != nil || rep2.Imported != 0 || rep2.Skipped != 1 {
		t.Fatalf("expected duplicate skipped on second import, got %+v err=%v", rep2, err)
	}

	// Test external Markdown directory import.
	extDir := filepath.Join(tmp, "ext-notes", "demo")
	_ = os.MkdirAll(extDir, 0o700)
	_ = os.WriteFile(filepath.Join(extDir, "hello.md"), []byte("# External Note\nImported from plain markdown.\n"), 0o600)
	mdRep, err := ImportMarkdownDir(filepath.Join(tmp, "ext-notes"))
	if err != nil || mdRep.Imported != 1 {
		t.Fatalf("ImportMarkdownDir: rep=%+v err=%v", mdRep, err)
	}
}
