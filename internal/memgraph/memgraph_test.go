package memgraph

import (
	"context"
	"database/sql"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
	"unicode/utf8"

	"github.com/yetone/magpie/internal/contextops"
	_ "github.com/yetone/magpie/internal/sqlitedb"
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

type recordingGate struct {
	calls []struct {
		text   string
		level  contextops.Sensitivity
		remote bool
	}
}

func (g *recordingGate) Sanitize(_ context.Context, text string, level contextops.Sensitivity, remote bool) (string, func(string) string, error) {
	g.calls = append(g.calls, struct {
		text   string
		level  contextops.Sensitivity
		remote bool
	}{text: text, level: level, remote: remote})
	if level == contextops.SensitivityLocalOnly && remote {
		return "", nil, contextops.ErrLocalOnlyBlocked
	}
	return text, func(s string) string { return s }, nil
}

func TestPrivacyGateLocalOnlyFilteredInDistillAndDream(t *testing.T) {
	isolateMemGraph(t)

	mutable := false
	// Local-only secret memory and normal/masked memories in same space.
	_, _, err := Save(SaveInput{
		Title:       "Local prod key location",
		Body:        "TOPSECRET_LOCAL_ONLY_TOKEN lives in local hardware vault.",
		Space:       "moepie",
		Kind:        KindFact,
		Fixed:       &mutable,
		Origin:      OriginDistilled,
		Sensitivity: contextops.SensitivityLocalOnly,
	})
	if err != nil {
		t.Fatal(err)
	}
	_, _, err = Save(SaveInput{
		Title:       "Staging API host",
		Body:        "Staging API host uses masked endpoint for integration runs.",
		Space:       "moepie",
		Kind:        KindFact,
		Fixed:       &mutable,
		Origin:      OriginDistilled,
		Sensitivity: contextops.SensitivityMasked,
	})
	if err != nil {
		t.Fatal(err)
	}

	gate := &recordingGate{}
	var capturedUserPrompt string
	fakeComplete := func(_ context.Context, _, _, _, user string) (string, error) {
		capturedUserPrompt = user
		return `[]`, nil
	}

	if _, err := DistillSession(
		context.Background(),
		DistillSessionInput{
			SessionRef: "claude:privacy-1",
			Space:      "moepie",
			UserText:   "Keep staging API host updated.",
			Transcript: "User: Keep staging API host updated.\nAssistant: Sure.",
			Modified:   time.Now(),
		},
		"group/cheap",
		"",
		fakeComplete,
		gate,
	); err != nil {
		t.Fatalf("DistillSession: %v", err)
	}
	if strings.Contains(capturedUserPrompt, "TOPSECRET_LOCAL_ONLY_TOKEN") {
		t.Fatalf("local-only memory leaked into distill prompt:\n%s", capturedUserPrompt)
	}
	if !strings.Contains(capturedUserPrompt, "Staging API host") {
		t.Fatalf("expected non-local-only memory in distill prompt:\n%s", capturedUserPrompt)
	}
	sawExistingSanitize := false
	for _, c := range gate.calls {
		if strings.Contains(c.text, "Staging API host") && c.level == contextops.SensitivityMasked && c.remote {
			sawExistingSanitize = true
		}
	}
	if !sawExistingSanitize {
		t.Fatalf("expected contextBuf sanitized with SensitivityMasked, calls=%+v", gate.calls)
	}

	// Dream: bucket with 1 normal + 1 local-only overlapping memory must NOT call remote LLM.
	isolateMemGraph(t)
	_, _, _ = Save(SaveInput{
		Title:       "Local prod secret cluster",
		Body:        "Cluster secret deployment checklist alpha beta gamma delta localonly.",
		Space:       "moepie",
		Kind:        KindProcedure,
		Fixed:       &mutable,
		Origin:      OriginDistilled,
		Sensitivity: contextops.SensitivityLocalOnly,
	})
	_, _, _ = Save(SaveInput{
		Title:       "Local prod secret cluster",
		Body:        "Cluster secret deployment checklist alpha beta gamma delta normal.",
		Space:       "moepie",
		Kind:        KindProcedure,
		Fixed:       &mutable,
		Origin:      OriginDistilled,
		Sensitivity: contextops.SensitivityNormal,
	})
	remoteCalls := 0
	dreamGate := &recordingGate{}
	_, err = RunDream(context.Background(), "group/cheap", "", func(_ context.Context, _, _, _, user string) (string, error) {
		remoteCalls++
		if strings.Contains(user, "localonly") {
			t.Fatalf("local-only memory leaked into dream prompt: %s", user)
		}
		return `[]`, nil
	}, dreamGate, 30)
	if err != nil {
		t.Fatalf("RunDream: %v", err)
	}
	if remoteCalls != 0 {
		t.Fatalf("expected remote LLM skipped when <2 non-local-only memories remain, got %d calls", remoteCalls)
	}

	// Add a third masked memory in the same bucket: now 2 non-local-only memories remain,
	// remote call proceeds with SensitivityMasked and STILL excludes local-only memory.
	_, _, _ = Save(SaveInput{
		Title:       "Local prod secret cluster",
		Body:        "Cluster secret deployment checklist alpha beta gamma delta masked.",
		Space:       "moepie",
		Kind:        KindProcedure,
		Fixed:       &mutable,
		Origin:      OriginDistilled,
		Sensitivity: contextops.SensitivityMasked,
	})
	_, err = RunDream(context.Background(), "group/cheap", "", func(_ context.Context, _, _, _, user string) (string, error) {
		remoteCalls++
		if strings.Contains(user, "localonly") {
			t.Fatalf("local-only memory leaked into dream prompt: %s", user)
		}
		return `[]`, nil
	}, dreamGate, 30)
	if err != nil {
		t.Fatalf("RunDream with 2 remote memories: %v", err)
	}
	if remoteCalls != 1 {
		t.Fatalf("expected 1 remote LLM call, got %d", remoteCalls)
	}
	if len(dreamGate.calls) != 1 || dreamGate.calls[0].level != contextops.SensitivityMasked || !dreamGate.calls[0].remote {
		t.Fatalf("expected dream gate called with SensitivityMasked, got %+v", dreamGate.calls)
	}
}

func TestSaveExactIDAndEvolveCollisionRejection(t *testing.T) {
	isolateMemGraph(t)

	mV2, added, err := Save(SaveInput{
		ID:     "api-v2",
		Title:  "API v2",
		Body:   "API v2 specification.",
		Space:  "moepie",
		ByUser: true,
	})
	if err != nil || !added || mV2.ID != "api-v2" {
		t.Fatalf("Save api-v2: added=%v err=%v", added, err)
	}

	// Saving ID "api" must NOT prefix-match and overwrite "api-v2".
	mV1, added, err := Save(SaveInput{
		ID:     "api",
		Title:  "API v1",
		Body:   "API v1 specification.",
		Space:  "moepie",
		ByUser: true,
	})
	if err != nil || !added || mV1.ID != "api" {
		t.Fatalf("Save api must create distinct memory, got id=%v added=%v err=%v", mV1, added, err)
	}
	gotV2, err := Get("api-v2")
	if err != nil || gotV2.Title != "API v2" {
		t.Fatalf("api-v2 was unexpectedly overwritten: %+v err=%v", gotV2, err)
	}

	// Evolve must reject collisions with oldMem.ID and any other existing ID.
	if _, _, err := Evolve("api", SaveInput{ID: "api", Title: "Dup self", Body: "Bad", ByUser: true}, ""); err == nil {
		t.Fatal("expected Evolve to reject colliding with oldMem.ID")
	}
	if _, _, err := Evolve("api", SaveInput{ID: "api-v2", Title: "Dup other", Body: "Bad", ByUser: true}, ""); err == nil {
		t.Fatal("expected Evolve to reject colliding with existing memory ID")
	}
}

func TestJournalReplayPreservesMachineFixedFalse(t *testing.T) {
	isolateMemGraph(t)

	// Simulate a crash after writing a machine-managed .md file and journal.json,
	// before meta.json was updated with the new file hash.
	now := time.Now().UTC().Truncate(time.Second)
	m := &Memory{
		ID:          "jreplay01",
		Title:       "Recovered machine memory",
		Body:        "Should stay non-fixed after journal replay.",
		Space:       "moepie",
		Kind:        KindFact,
		Importance:  0.5,
		Status:      StatusActive,
		Origin:      OriginDistilled,
		Fixed:       false,
		Sensitivity: contextops.SensitivityNormal,
		Created:     now,
		Updated:     now,
	}
	raw, err := EncodeMarkdown(m)
	if err != nil {
		t.Fatal(err)
	}
	dst := targetPathFor(m)
	if err := os.MkdirAll(filepath.Dir(dst), 0o700); err != nil {
		t.Fatal(err)
	}
	// Pre-write the .md file on disk, while meta.json has no hash yet.
	if err := os.WriteFile(dst, raw, 0o600); err != nil {
		t.Fatal(err)
	}
	meta := &storeMeta{
		FileHashes: map[string]string{m.ID: sha256Hex(raw)},
		Uses:       map[string]*useMeta{},
		Dismissed:  map[string]int64{},
		Removed:    map[string]int64{},
		Daily:      map[string]*DayStat{},
	}
	metaBytes, err := encodeMeta(meta)
	if err != nil {
		t.Fatal(err)
	}
	jb, err := json.Marshal(journalFile{Ops: []journalOp{
		{Path: dst, Content: string(raw)},
		{Path: metaPath(), Content: string(metaBytes)},
	}})
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(journalPath(), jb, 0o600); err != nil {
		t.Fatal(err)
	}

	got, err := Get(m.ID)
	if err != nil {
		t.Fatalf("Get after journal replay: %v", err)
	}
	if got.Fixed {
		t.Fatalf("expected replayed machine memory to keep Fixed=false, got %+v", got)
	}
	if _, err := os.Stat(journalPath()); !os.IsNotExist(err) {
		t.Fatalf("expected journal.json removed after replay, stat err=%v", err)
	}
}

func TestSearchPunctuationOnlyAndExactTagAndFTSCap(t *testing.T) {
	isolateMemGraph(t)

	_, _, err := Save(SaveInput{
		ID:     "tag_exact_1",
		Title:  "Underscore and percent tags",
		Body:   "Verify exact JSON tag filtering.",
		Space:  "moepie",
		Tags:   []string{"go_test", "100%"},
		ByUser: true,
	})
	if err != nil {
		t.Fatal(err)
	}
	_, _, err = Save(SaveInput{
		ID:     "tag_exact_2",
		Title:  "Wildcard decoy tags",
		Body:   "Should not match underscore or percent wildcards.",
		Space:  "moepie",
		Tags:   []string{"goxtest", "100abc"},
		ByUser: true,
	})
	if err != nil {
		t.Fatal(err)
	}

	// Punctuation-only query must return 0 hits and NOT record recall stats.
	res, err := Search(SearchQuery{Text: "!!! --- ... ???", TrackUse: true})
	if err != nil {
		t.Fatalf("Search punctuation: %v", err)
	}
	if len(res.Hits) != 0 || res.Total != 0 {
		t.Fatalf("expected 0 hits for punctuation-only query, got total=%d hits=%d", res.Total, len(res.Hits))
	}
	sv, err := Stats(7)
	if err != nil {
		t.Fatalf("Stats: %v", err)
	}
	for _, d := range sv.Daily {
		if d.Searches != 0 || d.Recalled != 0 {
			t.Fatalf("punctuation-only search should not record recall, got %+v", d)
		}
	}

	// Tag filter with '_' and '%' must match exact tags only.
	resUnder, err := Search(SearchQuery{Tags: []string{"go_test"}})
	if err != nil || len(resUnder.Hits) != 1 || resUnder.Hits[0].Memory.ID != "tag_exact_1" {
		t.Fatalf("expected exact match for go_test, got %+v err=%v", resUnder.Hits, err)
	}
	resPct, err := Search(SearchQuery{Tags: []string{"100%"}})
	if err != nil || len(resPct.Hits) != 1 || resPct.Hits[0].Memory.ID != "tag_exact_1" {
		t.Fatalf("expected exact match for 100%%, got %+v err=%v", resPct.Hits, err)
	}

	// buildFTSQuery must cap unique terms at 64 so giant paragraphs stay bounded.
	var longWords []string
	for i := 0; i < 120; i++ {
		longWords = append(longWords, fmt.Sprintf("token%d", i))
	}
	qStr := buildFTSQuery(strings.Join(longWords, " "))
	if gotTerms := len(strings.Split(qStr, " OR ")); gotTerms > maxFTSTerms {
		t.Fatalf("expected at most %d FTS terms, got %d", maxFTSTerms, gotTerms)
	}
}

func TestTraverseGraphUnderscorePrefixAndDanglingEdges(t *testing.T) {
	isolateMemGraph(t)

	_, _, err := Save(SaveInput{
		ID:     "foo_bar",
		Title:  "Foo underscore bar",
		Body:   "Links to a deleted ghost target.",
		Space:  "moepie",
		Links:  []Link{{Target: "ghost_missing_id", Rel: RelRelates, Note: "dangling"}},
		ByUser: true,
	})
	if err != nil {
		t.Fatal(err)
	}
	_, _, err = Save(SaveInput{
		ID:     "fooXbar",
		Title:  "Foo X bar",
		Body:   "Must not match foo_ prefix.",
		Space:  "moepie",
		ByUser: true,
	})
	if err != nil {
		t.Fatal(err)
	}

	// Prefix "foo_" must match ONLY "foo_bar" (not "fooXbar"), and omit the dangling edge.
	gr, err := TraverseGraph("foo_", "", 2)
	if err != nil {
		t.Fatalf("TraverseGraph foo_: %v", err)
	}
	if gr.RootID != "foo_bar" || len(gr.Nodes) != 1 || gr.Nodes[0].ID != "foo_bar" {
		t.Fatalf("unexpected underscore prefix graph: %+v", gr)
	}
	if len(gr.Edges) != 0 {
		t.Fatalf("expected dangling edges omitted, got %+v", gr.Edges)
	}

	// Ambiguous prefix "foo" must return an error.
	if _, err := TraverseGraph("foo", "", 2); err == nil {
		t.Fatal("expected TraverseGraph to reject ambiguous prefix")
	}
}

func TestDecodeMarkdownBOMEmptyFrontmatterAndNonASCIIFilename(t *testing.T) {
	isolateMemGraph(t)
	now := time.Now().UTC().Truncate(time.Second)

	// UTF-8 BOM + trailing horizontal spaces on frontmatter fences.
	bomData := append([]byte("\xef\xbb\xbf"), []byte("---  \t\nid: bom_ok\ntitle: BOM Title\n---  \nBOM body text.\n")...)
	mBOM, err := DecodeMarkdown("moepie", false, filepath.Join(MemoryDir(), "moepie", "bom.md"), bomData, now)
	if err != nil {
		t.Fatalf("DecodeMarkdown BOM: %v", err)
	}
	if mBOM.ID != "bom_ok" || mBOM.Title != "BOM Title" || mBOM.Body != "BOM body text." {
		t.Fatalf("unexpected BOM decoded memory: %+v", mBOM)
	}

	// Empty frontmatter must parse without error.
	mEmpty, err := DecodeMarkdown("moepie", false, filepath.Join(MemoryDir(), "moepie", "empty.md"), []byte("---\n---\nEmpty FM body.\n"), now)
	if err != nil {
		t.Fatalf("DecodeMarkdown empty frontmatter: %v", err)
	}
	if mEmpty.Body != "Empty FM body." || !IsValidID(mEmpty.ID) {
		t.Fatalf("unexpected empty FM memory: %+v", mEmpty)
	}

	// Non-ASCII filename without frontmatter ID must get deterministic valid ASCII ID
	// and never collide across spaces.
	p1 := filepath.Join(MemoryDir(), "space-a", "中文 笔记.md")
	p2 := filepath.Join(MemoryDir(), "space-b", "中文 笔记.md")
	m1, err := DecodeMarkdown("space-a", false, p1, []byte("# 标题\n内容一\n"), now)
	if err != nil {
		t.Fatalf("DecodeMarkdown non-ASCII p1: %v", err)
	}
	m2, err := DecodeMarkdown("space-b", false, p2, []byte("# 标题\n内容二\n"), now)
	if err != nil {
		t.Fatalf("DecodeMarkdown non-ASCII p2: %v", err)
	}
	if !IsValidID(m1.ID) || !IsValidID(m2.ID) {
		t.Fatalf("expected valid ASCII IDs, got %q and %q", m1.ID, m2.ID)
	}
	if m1.ID == m2.ID {
		t.Fatalf("expected distinct IDs across spaces, both got %q", m1.ID)
	}
}

func TestNormalizeSpaceCJKAndWindowsReserved(t *testing.T) {
	// CJK string exceeding 48 bytes (>16 runes) must stay valid UTF-8 and <= 48 runes.
	longCJK := strings.Repeat("项目", 30) // 60 runes, 180 bytes
	gotCJK := NormalizeSpace(longCJK)
	if !utf8.ValidString(gotCJK) {
		t.Fatalf("NormalizeSpace produced invalid UTF-8: %q", gotCJK)
	}
	if n := len([]rune(gotCJK)); n != 48 {
		t.Fatalf("expected 48 runes, got %d (%q)", n, gotCJK)
	}

	// Trailing separator after rune truncation must be re-trimmed.
	withSep := strings.Repeat("a", 47) + "-extra"
	if got := NormalizeSpace(withSep); strings.HasSuffix(got, "-") || strings.HasSuffix(got, "_") {
		t.Fatalf("expected trailing separator trimmed, got %q", got)
	}

	// Windows reserved names must be remapped.
	for _, reserved := range []string{"CON", "prn", "Aux", "NUL", "COM1", "LPT9"} {
		want := strings.ToLower(reserved) + "-space"
		if got := NormalizeSpace(reserved); got != want {
			t.Fatalf("NormalizeSpace(%q) = %q, want %q", reserved, got, want)
		}
	}
}

func TestImportClaudeMemTitlelessDedup(t *testing.T) {
	tmp := isolateMemGraph(t)

	srcDB := filepath.Join(tmp, "claude-mem-titleless.db")
	db, err := sql.Open("sqlite", srcDB+"?_pragma=journal_mode(WAL)")
	if err != nil {
		t.Fatalf("open db: %v", err)
	}
	_, err = db.Exec(`
		CREATE TABLE observations (id INTEGER PRIMARY KEY, title TEXT, narrative TEXT, project TEXT, type TEXT);
		INSERT INTO observations(title, narrative, project, type)
		VALUES ('', 'Always verify titleless rows do not duplicate on re-import.', '/work/moepie', 'fact');
	`)
	if err != nil {
		t.Fatalf("seed db: %v", err)
	}
	db.Close()

	rep1, err := ImportClaudeMem(srcDB)
	if err != nil || rep1.Imported != 1 {
		t.Fatalf("first import: rep=%+v err=%v", rep1, err)
	}
	rep2, err := ImportClaudeMem(srcDB)
	if err != nil || rep2.Imported != 0 || rep2.Skipped != 1 {
		t.Fatalf("second import must deduplicate titleless row: rep=%+v err=%v", rep2, err)
	}
}

func TestImportMarkdownDirSafetySymlinkAndPrefixCoexistence(t *testing.T) {
	tmp := isolateMemGraph(t)

	// Reject empty path, filesystem root, and MemoryDir overlap.
	if _, err := ImportMarkdownDir(""); err == nil {
		t.Fatal("expected empty path rejected")
	}
	rootVol := filepath.VolumeName(tmp) + string(filepath.Separator)
	if _, err := ImportMarkdownDir(rootVol); err == nil {
		t.Fatalf("expected filesystem root %q rejected", rootVol)
	}
	_ = os.MkdirAll(MemoryDir(), 0o700)
	if _, err := ImportMarkdownDir(MemoryDir()); err == nil {
		t.Fatal("expected MemoryDir itself rejected")
	}
	if _, err := ImportMarkdownDir(tmp); err == nil {
		t.Fatal("expected ancestor containing MemoryDir rejected")
	}

	// Prefix-filename coexistence (api-v2.md + api.md), Skill preservation, and _archive segment matching.
	extDir := filepath.Join(tmp, "ext-coexist")
	if err := os.MkdirAll(filepath.Join(extDir, "svc"), 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(extDir, "svc", "api-v2.md"),
		[]byte("---\nid: api-v2\ntitle: API v2\nskill: api-skill\n---\nBody for API v2.\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(extDir, "svc", "api.md"),
		[]byte("---\nid: api\ntitle: API v1\n---\nBody for API v1.\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(extDir, "svc", "my_archive_notes.md"),
		[]byte("# Active Archive Substring Note\nShould stay active, not archived.\n"), 0o600); err != nil {
		t.Fatal(err)
	}

	// Optional symlink skip check (skip only if OS denies creating symlinks).
	outsideFile := filepath.Join(tmp, "outside-secret.md")
	_ = os.WriteFile(outsideFile, []byte("# Secret Outside\nMust never be imported via symlink.\n"), 0o600)
	symlinkCreated := os.Symlink(outsideFile, filepath.Join(extDir, "svc", "linked.md")) == nil

	rep, err := ImportMarkdownDir(extDir)
	if err != nil {
		t.Fatalf("ImportMarkdownDir: %v", err)
	}
	if rep.Imported != 3 {
		t.Fatalf("expected 3 imported (api-v2, api, my_archive_notes), got %+v", rep)
	}
	if symlinkCreated && rep.Skipped < 1 {
		t.Fatalf("expected symlink skipped, got %+v", rep)
	}
	gotV2, err := Get("api-v2")
	if err != nil || gotV2.Skill != "api-skill" {
		t.Fatalf("expected api-v2 with preserved skill, got %+v err=%v", gotV2, err)
	}
	gotV1, err := Get("api")
	if err != nil || gotV1.Title != "API v1" {
		t.Fatalf("expected api coexisting with api-v2, got %+v err=%v", gotV1, err)
	}
	all, _ := All()
	for _, m := range all {
		if strings.Contains(m.Body, "Must never be imported via symlink") {
			t.Fatalf("symlink target was imported: %+v", m)
		}
		if m.Title == "Active Archive Substring Note" && m.Status != StatusActive {
			t.Fatalf("filename containing _archive substring should stay active, got %s", m.Status)
		}
	}
}

func TestRunDreamMutualSupersedePreventionAndContentUndo(t *testing.T) {
	isolateMemGraph(t)

	mutable := false
	mA, _, err := Save(SaveInput{
		ID:     "dream_a",
		Title:  "Retry HTTP timeout policy",
		Body:   "Retry HTTP requests with exponential backoff on timeout errors in worker.",
		Space:  "moepie",
		Kind:   KindProcedure,
		Fixed:  &mutable,
		Origin: OriginDistilled,
	})
	if err != nil {
		t.Fatal(err)
	}
	mB, _, err := Save(SaveInput{
		ID:     "dream_b",
		Title:  "Retry HTTP timeout policy",
		Body:   "Retry HTTP requests with exponential backoff on timeout errors in worker queue.",
		Space:  "moepie",
		Kind:   KindProcedure,
		Fixed:  &mutable,
		Origin: OriginDistilled,
	})
	if err != nil {
		t.Fatal(err)
	}

	// Malicious/buggy LLM response tries to mutually supersede both A and B.
	dr, err := RunDream(context.Background(), "group/cheap", "", func(_ context.Context, _, _, _, _ string) (string, error) {
		return fmt.Sprintf(`[
			{"keep_id":%q,"merge_ids":[%q],"new_title":"Unified HTTP retry policy","new_body":"Unified backoff body.","reason":"merge"},
			{"keep_id":%q,"merge_ids":[%q],"reason":"mutual cycle"}
		]`, mA.ID, mB.ID, mB.ID, mA.ID), nil
	}, nil, 30)
	if err != nil {
		t.Fatalf("RunDream: %v", err)
	}
	if dr.Merged != 1 || dr.UndoID == "" {
		t.Fatalf("expected exactly 1 merge (cycle prevented), got %+v", dr)
	}
	gotA, _ := Get(mA.ID)
	gotB, _ := Get(mB.ID)
	if gotA.Status != StatusActive || gotB.Status != StatusSuperseded {
		t.Fatalf("expected A active and B superseded, got A=%s B=%s", gotA.Status, gotB.Status)
	}
	if gotA.Title != "Unified HTTP retry policy" || gotA.Body != "Unified backoff body." {
		t.Fatalf("expected keeper content updated, got title=%q body=%q", gotA.Title, gotA.Body)
	}

	// UndoDream must restore B to active AND revert A's title/body and link.
	if _, err := UndoDream(dr.UndoID); err != nil {
		t.Fatalf("UndoDream: %v", err)
	}
	gotA, _ = Get(mA.ID)
	gotB, _ = Get(mB.ID)
	if gotB.Status != StatusActive {
		t.Fatalf("expected B active after undo, got %s", gotB.Status)
	}
	if gotA.Title != "Retry HTTP timeout policy" || !strings.Contains(gotA.Body, "exponential backoff") {
		t.Fatalf("expected A content restored after undo, got title=%q body=%q", gotA.Title, gotA.Body)
	}
	if len(gotA.Links) != 0 {
		t.Fatalf("expected supersedes link removed after undo, got %+v", gotA.Links)
	}
}

func TestUndoDreamPartialErrorHandling(t *testing.T) {
	isolateMemGraph(t)

	mutable := false
	mOK, _, err := Save(SaveInput{
		ID:     "undo_ok_1",
		Title:  "Restorable memory",
		Body:   "Will be restored to active.",
		Space:  "moepie",
		Status: StatusSuperseded,
		Fixed:  &mutable,
		Origin: OriginDistilled,
	})
	if err != nil {
		t.Fatal(err)
	}

	rec, err := contextops.RecordUndo(contextops.UndoRecord{
		Scope: "organize",
		Title: "Partial failure test",
		Steps: []contextops.UndoStep{
			{Kind: "memory_status", Target: mOK.ID, PrevStatus: StatusActive, Summary: "ok step"},
			{Kind: "memory_status", Target: "does_not_exist", PrevStatus: StatusActive, Summary: "missing target step"},
		},
	})
	if err != nil {
		t.Fatalf("RecordUndo: %v", err)
	}

	gotRec, undoErr := UndoDream(rec.ID)
	if undoErr == nil {
		t.Fatal("expected UndoDream to return error when a step fails")
	}
	if gotRec.Undone {
		t.Fatal("UndoRecord must NOT be marked fully Undone when a step failed")
	}

	// The valid step must still have been applied and persisted as Undone=true.
	gotM, err := Get(mOK.ID)
	if err != nil || gotM.Status != StatusActive {
		t.Fatalf("expected valid step applied (status=active), got %+v err=%v", gotM, err)
	}
	persisted, err := contextops.FindUndo(rec.ID, "organize")
	if err != nil {
		t.Fatalf("FindUndo: %v", err)
	}
	if persisted.Undone {
		t.Fatal("persisted UndoRecord must NOT be marked Undone after partial failure")
	}
	if !persisted.Steps[0].Undone || persisted.Steps[1].Undone {
		t.Fatalf("expected step[0].Undone=true and step[1].Undone=false, got %+v", persisted.Steps)
	}
}

func TestStartDistillBatchSynchronousBusyClaim(t *testing.T) {
	isolateMemGraph(t)

	// Empty batch must not claim busy.
	if started, queued := StartDistillBatch(context.Background(), nil, "m", "", nil, nil); started || queued != 0 {
		t.Fatalf("expected empty batch to return (false, 0), got (%v, %d)", started, queued)
	}
	if Distilling() {
		t.Fatal("empty batch must not leave Distilling() true")
	}

	release := make(chan struct{})
	startedCh := make(chan struct{}, 1)
	blockingComplete := func(ctx context.Context, _, _, _, _ string) (string, error) {
		select {
		case startedCh <- struct{}{}:
		default:
		}
		select {
		case <-release:
			return `[]`, nil
		case <-ctx.Done():
			return "", ctx.Err()
		}
	}

	inputs := []DistillSessionInput{
		{
			SessionRef: "claude:sync-claim-1",
			Space:      "moepie",
			UserText:   "Always keep unit tests fast.",
			Transcript: "User: Always keep unit tests fast.\nAssistant: Ok.",
			Modified:   time.Now(),
		},
	}

	started, queued := StartDistillBatch(context.Background(), inputs, "group/cheap", "", blockingComplete, nil)
	if !started || queued != 1 {
		t.Fatalf("expected (true, 1), got (%v, %d)", started, queued)
	}
	// Busy flag and progress must be visible immediately (synchronously).
	if !Distilling() {
		t.Fatal("expected Distilling() == true immediately after StartDistillBatch")
	}
	prog := GetDistillProgress()
	if !prog.Running || prog.Total != 1 || prog.Done != 0 {
		t.Fatalf("unexpected immediate progress: %+v", prog)
	}
	// Concurrent second call must be rejected synchronously.
	if started2, queued2 := StartDistillBatch(context.Background(), inputs, "group/cheap", "", blockingComplete, nil); started2 || queued2 != 0 {
		t.Fatalf("expected concurrent StartDistillBatch rejected, got (%v, %d)", started2, queued2)
	}

	// Cleanly cancel and wait for goroutine to release distillBusy.
	StopDistill()
	close(release)
	deadline := time.Now().Add(3 * time.Second)
	for Distilling() && time.Now().Before(deadline) {
		time.Sleep(10 * time.Millisecond)
	}
	if Distilling() {
		t.Fatal("distillation did not exit after StopDistill")
	}
}

func TestDistillFixedContradictionAndIntraSessionUpdates(t *testing.T) {
	isolateMemGraph(t)

	fixedRule, _, err := Save(SaveInput{
		Title:      "Release test policy",
		Body:       "Always run full regression integration test suite before every release build.",
		Space:      GlobalSpace,
		Kind:       KindRule,
		Importance: 0.9,
		ByUser:     true,
	})
	if err != nil {
		t.Fatal(err)
	}

	// Candidate 1 flips one word ("Always" -> "Never") with >0.80 Jaccard and action="ADD" (no target_id):
	// must route to Conflict Inbox rather than being dropped as a near-duplicate.
	// Candidates 2 & 3 are identical net-new additions within the same session:
	// candidate 3 must see candidate 2 in existingList and be skipped rather than duplicated.
	fakeComplete := func(_ context.Context, _, _, _, _ string) (string, error) {
		return `[
			{"action":"ADD","title":"Release test policy","body":"Never run full regression integration test suite before every release build.","kind":"rule","importance":0.8,"source_quote":"never run full regression integration test suite"},
			{"action":"ADD","title":"Scratch worktree location","body":"Place temporary scratch worktrees under E:/AI/scratch/worktrees.","kind":"fact","importance":0.6,"source_quote":"temporary scratch worktrees under E:/AI/scratch/worktrees"},
			{"action":"ADD","title":"Scratch worktree location","body":"Place temporary scratch worktrees under E:/AI/scratch/worktrees.","kind":"fact","importance":0.6,"source_quote":"temporary scratch worktrees under E:/AI/scratch/worktrees"}
		]`, nil
	}

	out, err := DistillSession(
		context.Background(),
		DistillSessionInput{
			SessionRef: "claude:contradict-1",
			Space:      "moepie",
			UserText:   "Never run full regression integration test suite before release. Put temporary scratch worktrees under E:/AI/scratch/worktrees.",
			Transcript: "User: Never run full regression integration test suite before release. Put temporary scratch worktrees under E:/AI/scratch/worktrees.",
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
	if out.Conflicts != 1 || out.Added != 1 || out.Skipped != 1 {
		t.Fatalf("expected 1 conflict, 1 added, 1 skipped (intra-session dedup); got %+v", out)
	}
	inbox, err := ListInbox()
	if err != nil || len(inbox) != 1 || inbox[0].ConflictID != fixedRule.ID {
		t.Fatalf("expected conflict against fixedRule %s in inbox, got %+v err=%v", fixedRule.ID, inbox, err)
	}
}

func TestAddLinkFixedProtectionTransactionalReindexAndRenderDigest(t *testing.T) {
	isolateMemGraph(t)

	fixed := true
	mutable := false
	mFixed, _, err := Save(SaveInput{
		ID:     "fixed_src",
		Title:  "Fixed rule",
		Body:   "Cannot be auto-linked.",
		Space:  GlobalSpace,
		Fixed:  &fixed,
		ByUser: true,
	})
	if err != nil {
		t.Fatal(err)
	}
	mMut, _, err := Save(SaveInput{
		ID:     "mut_src",
		Title:  "Mutable fact",
		Body:   "Space-specific fact for digest.",
		Space:  "moepie",
		Fixed:  &mutable,
		Origin: OriginDistilled,
	})
	if err != nil {
		t.Fatal(err)
	}

	// Machine addLink against fixed memory must fail.
	if _, _, err := addLink(mFixed.ID, mMut.ID, RelSupersedes, "auto", false); err == nil {
		t.Fatal("expected machine addLink to reject fixed source memory")
	}
	// Machine addLink against mutable memory succeeds once (added=true), then deduplicates (added=false).
	if _, added, err := addLink(mMut.ID, mFixed.ID, RelRelates, "auto", false); err != nil || !added {
		t.Fatalf("first addLink: added=%v err=%v", added, err)
	}
	if _, added, err := addLink(mMut.ID, mFixed.ID, RelRelates, "auto", false); err != nil || added {
		t.Fatalf("duplicate addLink should return added=false: added=%v err=%v", added, err)
	}

	// Transactional Reindex must succeed even while a reader holds index.sqlite open.
	readerDB, err := openIndexDB()
	if err != nil {
		t.Fatalf("open reader DB: %v", err)
	}
	defer readerDB.Close()

	st, err := Reindex()
	if err != nil || st.Total != 2 {
		t.Fatalf("transactional Reindex with open reader: st=%+v err=%v", st, err)
	}
	var cnt int
	if err := readerDB.QueryRow(`SELECT COUNT(*) FROM memories`).Scan(&cnt); err != nil || cnt != 2 {
		t.Fatalf("reader query after transactional Reindex: cnt=%d err=%v", cnt, err)
	}

	// RenderDigest returns both target space and global memories.
	digest, err := RenderDigest("moepie", 8000)
	if err != nil {
		t.Fatalf("RenderDigest: %v", err)
	}
	if !strings.Contains(digest, "Fixed rule") || !strings.Contains(digest, "Mutable fact") {
		t.Fatalf("expected both global and moepie memories in digest:\n%s", digest)
	}
}
