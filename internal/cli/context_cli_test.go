package cli

import (
	"path/filepath"
	"testing"

	"github.com/yetone/magpie/internal/contextops"
	"github.com/yetone/magpie/internal/memgraph"
)

func TestMemCLIFlow(t *testing.T) {
	tmp := t.TempDir()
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

	if err := memCmd([]string{"add", "--title", "CLI memory test", "--body", "Verify fast path zero resident CLI.", "--space", "moepie", "--kind", "rule"}); err != nil {
		t.Fatalf("mem add: %v", err)
	}
	// Trailing flags after positional query must be parsed cleanly.
	if err := memCmd([]string{"search", "fast path", "--with-links", "--json"}); err != nil {
		t.Fatalf("mem search trailing flags: %v", err)
	}
	all, err := memgraph.All()
	if err != nil || len(all) != 1 {
		t.Fatalf("expected 1 saved memory, got %d err=%v", len(all), err)
	}
	// Trailing flags after positional id for evolve & graph & show.
	if err := memCmd([]string{"evolve", all[0].ID, "--title", "CLI memory test v2", "--body", "Updated fast path rule.", "--note", "cli evolve"}); err != nil {
		t.Fatalf("mem evolve trailing flags: %v", err)
	}
	if err := memCmd([]string{"graph", all[0].ID, "--depth", "2", "--json"}); err != nil {
		t.Fatalf("mem graph trailing flags: %v", err)
	}
	if err := memCmd([]string{"show", all[0].ID, "--json"}); err != nil {
		t.Fatalf("mem show trailing flags: %v", err)
	}
	if err := memCmd([]string{"status", "--json"}); err != nil {
		t.Fatalf("mem status: %v", err)
	}
	if err := memCmd([]string{"reindex"}); err != nil {
		t.Fatalf("mem reindex: %v", err)
	}
	if err := memCmd([]string{"inbox"}); err != nil {
		t.Fatalf("mem inbox: %v", err)
	}
}
