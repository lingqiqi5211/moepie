package gui

import (
	"encoding/json"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/yetone/magpie/internal/provider"
)

func TestFailSaysAgyRunning(t *testing.T) {
	cases := []struct {
		name         string
		r            provider.AgyRunning
		said         string
		pids         string
		pluginInPIDs string
	}{
		{"app", provider.AgyRunning{App: true}, "Quit the Antigravity app first", "", ""},
		{"agy", provider.AgyRunning{PIDs: []int{20, 50}}, "Quit agy (pid {pids}) first", "20, 50", ""},
		{"both", provider.AgyRunning{App: true, PIDs: []int{20}, Plugin: []int{60}}, "Quit the Antigravity app and agy (pid {pids})", "20, 60", "60"},
		{"plugin's", provider.AgyRunning{Plugin: []int{60}}, "The Antigravity CLI plugin's agy (pid {plugin})", "60", "60"},
		{"app and plugin's", provider.AgyRunning{App: true, Plugin: []int{60}}, "Quit the Antigravity app and agy (pid {pids})", "60", "60"},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			rw := httptest.NewRecorder()
			r := c.r
			fail(rw, &r)
			var out map[string]string
			if err := json.Unmarshal(rw.Body.Bytes(), &out); err != nil {
				t.Fatal(err)
			}
			if rw.Code != 400 || out["code"] != "agy_running" || !strings.HasPrefix(out["said"], c.said) || out["pids"] != c.pids || out["plugin"] != c.pluginInPIDs || !strings.HasPrefix(out["error"], "quit ") {
				t.Fatalf("got %d %+v", rw.Code, out)
			}
		})
	}
	rw := httptest.NewRecorder()
	fail(rw, &provider.AgyUnlistedError{Err: os.ErrPermission})
	var out map[string]string
	if err := json.Unmarshal(rw.Body.Bytes(), &out); err != nil {
		t.Fatal(err)
	}
	if rw.Code != 400 || out["code"] != "agy_unlisted" || out["said"] != agyUnlistedSaid {
		t.Fatalf("unlisted: %d %+v", rw.Code, out)
	}
}

func TestAgyRunningSaidIsTranslated(t *testing.T) {
	b, err := os.ReadFile(filepath.Join("assets", "i18n.js"))
	if err != nil {
		t.Fatal(err)
	}
	src := string(b)
	keys := []string{agyUnlistedSaid}
	for _, r := range []provider.AgyRunning{{App: true}, {PIDs: []int{1}}, {App: true, PIDs: []int{1}}, {Plugin: []int{1}}} {
		keys = append(keys, agyRunningSaid(r))
	}
	for _, k := range keys {
		want := `"` + k + `":`
		if got := strings.Count(src, want); got != 4 {
			t.Errorf("i18n.js has %d translations for %q, want 4", got, k)
		}
	}
}
