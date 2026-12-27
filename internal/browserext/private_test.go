//go:build !windows

package browserext

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
)

// config.js holds the gateway settings the extension talks with: it is its
// user's alone to read, a new one, one an older magpie wrote as anyone's
// (changed or not), and one whose temporary file was left behind as such.
func TestConfigIsItsUsers(t *testing.T) {
	dir := filepath.Join(t.TempDir(), "ext")
	p := filepath.Join(dir, "config.js")
	write := func(when, gw string) {
		t.Helper()
		if err := Write(dir, gw); err != nil {
			t.Fatalf("%s: %v", when, err)
		}
		ws := "ws" + strings.TrimPrefix(gw, "http")
		if b, _ := os.ReadFile(p); !strings.Contains(string(b), ws) {
			t.Fatalf("%s: no gateway in %s", when, b)
		}
		if st, err := os.Stat(p); err != nil || st.Mode().Perm() != 0o600 {
			t.Errorf("%s: %v (%v), want 0600", when, st.Mode().Perm(), err)
		}
	}
	write("new", "http://127.0.0.1:3425")
	for _, gw := range []string{"http://127.0.0.1:3425", "http://127.0.0.1:3426"} { // the same, and changed
		if err := os.Chmod(p, 0o644); err != nil {
			t.Fatal(err)
		}
		write("over a 644 one, "+gw, gw)
	}
	if err := os.WriteFile(p+".tmp", nil, 0o600); err != nil {
		t.Fatal(err)
	}
	if err := os.Chmod(p+".tmp", 0o644); err != nil {
		t.Fatal(err)
	}
	write("a temporary file left behind", "http://127.0.0.1:3427")
	if st, err := os.Stat(filepath.Join(dir, "background.js")); err != nil || st.Mode().Perm()&0o044 == 0 {
		t.Errorf("background.js has no key and is %v (%v)", st.Mode().Perm(), err)
	}
}
