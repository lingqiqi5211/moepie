package gui

import (
	"bytes"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/yetone/magpie/internal/provider"
	"github.com/yetone/magpie/internal/testenv"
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

// What the window says of an agy switch, and its temporary checkbox for
// agy 1.5.29 and older's sign-in, is in every language i18n.js has.
func TestAgyUnifiedSaidIsTranslated(t *testing.T) {
	b, err := os.ReadFile(filepath.Join("assets", "i18n.js"))
	if err != nil {
		t.Fatal(err)
	}
	src := string(b)
	for _, k := range []string{agyStaysSaid[true], agyStaysSaid[false], "Also sign in for agy 1.5.29 and older"} {
		if got := strings.Count(src, `"`+k+`":`); got != 4 {
			t.Errorf("i18n.js has %d translations for %q, want 4", got, k)
		}
	}
}

// The temporary checkbox under Add another Antigravity account keeps its
// choice for the next sign-ins, and the providers' state says it.
func TestAgyLegacySignInChoiceIsKept(t *testing.T) {
	dir := t.TempDir()
	testenv.SetHome(t, dir)
	t.Setenv("XDG_CONFIG_HOME", filepath.Join(dir, "config"))
	t.Setenv("XDG_CACHE_HOME", filepath.Join(dir, "cache"))
	for _, on := range []bool{true, false} {
		rec := httptest.NewRecorder()
		body, _ := json.Marshal(map[string]bool{"on": on})
		Handler(&openCounter{}, nil).ServeHTTP(rec, httptest.NewRequest("POST", "/api/signin/agylegacy", bytes.NewReader(body)))
		if rec.Code != http.StatusOK {
			t.Fatalf("on %v: %d %s", on, rec.Code, rec.Body)
		}
		var st struct {
			AgyLegacy bool `json:"agyLegacy"`
		}
		if err := json.Unmarshal(rec.Body.Bytes(), &st); err != nil || st.AgyLegacy != on || provider.AgyLegacySignIn() != on {
			t.Fatalf("on %v: state says %v, kept %v (%v)", on, st.AgyLegacy, provider.AgyLegacySignIn(), err)
		}
	}
}
