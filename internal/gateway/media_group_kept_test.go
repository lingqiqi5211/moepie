package gateway

import (
	"testing"

	"github.com/yetone/magpie/internal/provider"
)

// A ChatGPT account's fetched list names its chat models alone, so a
// drawing group's codex/gpt-image-2, which magpie lists itself, isn't gone
// from it and stays the group's; a chat model the list lacks still is
// skipped (#10239).
func TestDrawingGroupKeepsAMemberNoListNames(t *testing.T) {
	codexSignedIn(t)
	hiddenListBackend(t)
	p, err := provider.Find("codex")
	if err != nil {
		t.Fatal(err)
	}
	if _, err := p.Fetch(t.Context()); err != nil {
		t.Fatal(err)
	}
	if err := provider.SaveGroup(provider.Group{ID: "art", Name: "art", Members: []string{"codex/" + codexDrawer, "codex/gpt-gone"}, Routing: provider.Ordered}); err != nil {
		t.Fatal(err)
	}
	_, got, ok := provider.FindGroup("group/art")
	if !ok || len(got) != 1 || got[0].Model != codexDrawer {
		t.Fatalf("members %+v, want codex/%s alone", got, codexDrawer)
	}
	if _, _, ok := drawingGroup("group/art", got[0].Provider, codexDrawer); !ok {
		t.Fatal("the group draws nothing")
	}
}
