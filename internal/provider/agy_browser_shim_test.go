//go:build linux || darwin

package provider

import (
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
)

// agy's own launcher, run with the temp home, opens nothing: the shim in
// front of PATH answers for xdg-open (open on a Mac) and magpie opens the
// link with the reader's environment.
func TestAgyBrowserShimOpensNothing(t *testing.T) {
	dir := t.TempDir()
	cmd := exec.Command("sh", "-c", "command -v xdg-open; command -v open; xdg-open https://example.com && echo ran")
	cmd.Env = []string{"PATH=/usr/bin:/bin", "HOME=" + dir}
	if !agyBrowserShim(dir, cmd) {
		t.Fatal("no shim")
	}
	n := 0
	for _, kv := range cmd.Env {
		if strings.HasPrefix(kv, "PATH=") {
			n++
		}
	}
	if n != 1 {
		t.Fatalf("PATH set %d times: %q", n, cmd.Env)
	}
	out, err := cmd.CombinedOutput()
	if err != nil {
		t.Fatalf("%v: %s", err, out)
	}
	bin := filepath.Join(dir, ".moepie-bin")
	lines := strings.Fields(string(out))
	if len(lines) != 3 || lines[0] != filepath.Join(bin, "xdg-open") || lines[1] != filepath.Join(bin, "open") || lines[2] != "ran" {
		t.Fatalf("shims not first: %q", out)
	}
	if _, err := os.Stat(filepath.Join(bin, "xdg-open")); err != nil {
		t.Fatal(err)
	}
}
