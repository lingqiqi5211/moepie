package cli

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/yetone/magpie/internal/update"
)

// `magpie update` from a package: the AUR's magpie-bin (/usr/bin/magpie),
// and this fork's moepie-bin (/usr/bin/moepie). The first asked for the
// password and replaced the package's file under pacman (shuhai on
// Discord); both now say the version is out and the command that updates
// the package, and replace nothing.
func packagedUpdate(t *testing.T, pkg string) error {
	t.Helper()
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path == "/asset" {
			t.Errorf("a packaged binary downloaded the release")
		}
		json.NewEncoder(w).Encode(update.Release{Version: "0.1.11", URL: "https://github.com/yetone/magpie-releases/releases/tag/v0.1.11",
			Assets: map[string]update.Asset{update.BinaryAsset(): {URL: "http://" + r.Host + "/asset"}}})
	}))
	defer srv.Close()
	t.Setenv("MAGPIE_UPDATE_FEED", srv.URL)
	exe := filepath.Join(t.TempDir(), "magpie")
	if err := os.WriteFile(exe, []byte("magpie"), 0o755); err != nil {
		t.Fatal(err)
	}
	wasV, wasX, wasE, wasP := version, updateExecutable, updateCanElevate, updatePackagedBy
	t.Cleanup(func() { version, updateExecutable, updateCanElevate, updatePackagedBy = wasV, wasX, wasE, wasP })
	version = "0.1.10"
	updateExecutable = func() (string, error) { return exe, nil }
	updateCanElevate = func() bool { return true }
	updatePackagedBy = func(string) *update.Packaged { return &update.Packaged{Manager: "pacman", Package: pkg} }

	err := updateCmd([]string{"update"})
	if b, _ := os.ReadFile(exe); string(b) != "magpie" {
		t.Fatalf("the package's file was changed: %q", b)
	}
	return err
}

func TestUpdatePackagedSaysTheManager(t *testing.T) {
	err := packagedUpdate(t, "magpie-bin")
	if err == nil || !strings.Contains(err.Error(), "pacman") || !strings.Contains(err.Error(), "yay -S magpie-bin") {
		t.Fatalf("%v", err)
	}
}

// moepie-bin is served by this fork's own pacman repository: the AUR helper
// it never came from would not find it.
func TestUpdateForkPackagedSaysPacman(t *testing.T) {
	err := packagedUpdate(t, "moepie-bin")
	if err == nil || !strings.Contains(err.Error(), "sudo pacman -Syu") || strings.Contains(err.Error(), "yay") {
		t.Fatalf("%v", err)
	}
}
