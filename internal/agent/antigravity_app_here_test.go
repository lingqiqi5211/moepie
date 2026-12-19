package agent

import (
	"os"
	"path/filepath"
	"testing"

	"github.com/yetone/magpie/internal/provider"
)

// The agent package tells provider whether the Antigravity app is here, so
// a switch of agy's sign-in leaves the app's unified sign-in where it is;
// the file only the app's backend writes says it is, as Linux's unpacked
// tarball leaves nothing else to find.
func TestAntigravityAppHereTellsProvider(t *testing.T) {
	if provider.AgyDesktopInstalled == nil {
		t.Fatal("provider isn't told whether the Antigravity app is installed")
	}
	home := t.TempDir()
	pb := filepath.Join(home, ".gemini", "antigravity", "agyhub_summaries_proto.pb")
	if err := os.MkdirAll(filepath.Dir(pb), 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(pb, nil, 0o600); err != nil {
		t.Fatal(err)
	}
	if !antigravityAppHere(home) {
		t.Fatal("the app's backend file doesn't count")
	}
}
