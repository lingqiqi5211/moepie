package memgraph

import (
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/yetone/magpie/internal/settings"
)

func TestRecallIsolationAndActualUse(t *testing.T) {
	home := isolateMemGraph(t)
	t.Setenv("XDG_CONFIG_HOME", home)
	if !strings.HasPrefix(settings.Dir(), home+string(os.PathSeparator)) {
		t.Fatal("test needs an isolated config directory")
	}
	a, b := filepath.Join(home, "a", "same"), filepath.Join(home, "b", "same")
	child := filepath.Join(a, "sub")
	for _, d := range []string{child, b, settings.Dir()} {
		if err := os.MkdirAll(d, 0700); err != nil {
			t.Fatal(err)
		}
	}
	catalog, _ := json.Marshal(map[string]any{"projects": []map[string]string{{"dir": a}, {"dir": b}}})
	if err := os.WriteFile(filepath.Join(settings.Dir(), "library.json"), catalog, 0600); err != nil {
		t.Fatal(err)
	}
	grant, token, err := GrantRecall("pi", a, true)
	if err != nil {
		t.Fatal(err)
	}
	other, _, err := GrantRecall("pi", b, false)
	if err != nil {
		t.Fatal(err)
	}
	codex, key, err := GrantRecall("codex", a, false)
	if err != nil {
		t.Fatal(err)
	}
	if grant.ProjectSpace == other.ProjectSpace || grant.ProjectSpace != codex.ProjectSpace {
		t.Fatal("project scope tied to basename or harness")
	}
	if AuthorizeRecallManagement(token) == nil {
		t.Fatal("recall token can manage memories")
	}
	put := func(space, title string, shared bool) *Memory {
		t.Helper()
		m, _, err := Save(SaveInput{Title: title, Body: "workflow " + title, Space: space, Kind: KindRule, Shared: &shared, ByUser: true})
		if err != nil {
			t.Fatal(err)
		}
		return m
	}
	local := put(grant.ProjectSpace, "build with make", false)
	foreign := put(other.ProjectSpace, "private deploy", false)
	private := put(GlobalSpace, "unshared rule", false)
	shared := put(GlobalSpace, "shared convention", true)
	if _, err := AddLink(local.ID, foreign.ID, "related", "private link"); err != nil {
		t.Fatal(err)
	}
	scope, err := AuthorizeRecall(child, token)
	if err != nil {
		t.Fatal(err)
	}
	if scope.Space() != grant.ProjectSpace {
		t.Fatal("subdirectory didn't resolve to its project")
	}
	for _, id := range []string{foreign.ID, private.ID} {
		if _, err := scope.Show(id); !errors.Is(err, ErrNotFound) {
			t.Fatalf("hidden memory visible: %v", err)
		}
		if _, err := scope.Graph(id, 2); !errors.Is(err, ErrNotFound) {
			t.Fatalf("private root resolved: %v", err)
		}
	}
	wrong, err := AuthorizeRecall(b, token)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := wrong.Show(local.ID); !errors.Is(err, ErrNotFound) {
		t.Fatal("wrong project retained granted project access")
	}
	if _, err := wrong.Show(shared.ID); err != nil {
		t.Fatalf("explicitly shared global: %v", err)
	}
	preview, err := PreviewRecall(a, "pi")
	if err != nil {
		t.Fatal(err)
	}
	q := SearchQuery{Text: "workflow", WithLinks: true}
	hits, err := preview.Search(q)
	if err != nil || len(hits.Hits) != 2 {
		t.Fatalf("preview: %d %v", len(hits.Hits), err)
	}
	encoded, _ := json.Marshal(hits)
	for _, secret := range []string{foreign.ID, private.ID, "private link", home} {
		if strings.Contains(string(encoded), secret) {
			t.Fatalf("private search field %q", secret)
		}
	}
	graph, err := scope.Graph(local.ID, 2)
	if err != nil || len(graph.Nodes) != 1 || len(graph.Edges) > 0 {
		t.Fatalf("private link visible: %+v %v", graph, err)
	}
	activity, _, err := RecallActivity()
	if err != nil || len(activity) > 0 {
		t.Fatalf("preview counted as real use: %v %v", activity, err)
	}
	if err := scope.RecordReturns(hits.Hits); err != nil {
		t.Fatal(err)
	}
	if err := scope.RecordDetail(local.ID); err != nil {
		t.Fatal(err)
	}
	if err := scope.Feedback(local.ID, local.Version, ""); err != nil {
		t.Fatal(err)
	}
	for range 2 {
		if err := scope.Feedback(local.ID, local.Version, "use the new command"); err != nil {
			t.Fatal(err)
		}
	}
	activity, queue, err := RecallActivity()
	if err != nil || len(queue) != 1 || activity[grant.ID] != (RecallUsage{Queries: 1, Returned: 2, Details: 1, Adopted: 1, Corrected: 1}) {
		t.Fatalf("use counters: %v %+v %v", activity, queue, err)
	}
	next, _, err := Evolve(local.ID, SaveInput{Title: "test command", Body: "workflow use go test", ExpectedVersion: local.Version, ByUser: true}, "updated")
	if err != nil {
		t.Fatal(err)
	}
	if err := scope.Feedback(local.ID, local.Version, ""); !errors.Is(err, ErrRecallChanged) {
		t.Fatalf("adopted old version: %v", err)
	}
	second, err := AuthorizeRecall(a, key)
	if err != nil {
		t.Fatal(err)
	}
	result, err := second.Search(q)
	if err != nil || len(result.Hits) != 1 || result.Hits[0].Memory.ID != next.ID || next.Version != local.Version+1 {
		t.Fatalf("cross-harness update: %+v %v", result, err)
	}
	if err := RevokeRecall(codex.ID); err != nil {
		t.Fatal(err)
	}
	if _, err := AuthorizeRecall(a, key); !errors.Is(err, ErrRecallDenied) {
		t.Fatal("revoked token still accepted")
	}
}
