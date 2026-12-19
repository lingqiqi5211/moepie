package gui

import (
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/yetone/magpie/internal/provider"
)

// An agy switch that left newer agy or the Antigravity app on the account
// they had says so, by which of them; one that left nothing says nothing.
func TestAgySwitchNotice(t *testing.T) {
	if n := agySwitchNotice(false, false); n != nil {
		t.Fatalf("a switch that left nothing says %+v", n)
	}
	for _, newAgy := range []bool{true, false} {
		n := agySwitchNotice(newAgy, true)
		if n == nil || n.Said != agyStaysSaid[newAgy] || !strings.Contains(n.Said, "{user}") {
			t.Fatalf("newAgy %v: %+v", newAgy, n)
		}
	}
	if strings.Contains(agyStaysSaid[false], "Newer agy") || !strings.Contains(agyStaysSaid[true], "Newer agy") {
		t.Fatal("the notices don't say which stays")
	}
}

// What the window says of an agy switch, and an import of a unified
// sign-in magpie has no account for, is in every language i18n.js has.
func TestAgyUnifiedSaidIsTranslated(t *testing.T) {
	b, err := os.ReadFile(filepath.Join("assets", "i18n.js"))
	if err != nil {
		t.Fatal(err)
	}
	src := string(b)
	for _, k := range []string{agyStaysSaid[true], agyStaysSaid[false], provider.AgyUnifiedNoAccount} {
		if got := strings.Count(src, `"`+k+`":`); got != 4 {
			t.Errorf("i18n.js has %d translations for %q, want 4", got, k)
		}
	}
}
