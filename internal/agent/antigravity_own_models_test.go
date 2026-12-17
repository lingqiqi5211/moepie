package agent

import (
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/yetone/magpie/internal/plugin"
	"github.com/yetone/magpie/internal/provider"
	"github.com/yetone/magpie/internal/settings"
)

// On magpie's gateway, Antigravity's app drops the models its own Google
// sign-in gave it (zysicyj on X: "either official models or custom ones,
// can it have both?"). What brings them back beside magpie's is a Google
// account that serves them through magpie: one under the Antigravity
// subscription that answers requests (one kept for switching alone serves
// nothing), or under either of agy's plugins. The notice says so while
// there is none.
func TestAntigravityOwnModelsNotice(t *testing.T) {
	home := antigravityHome(t)
	path := filepath.Join(home, ".antigravity", "settings.json")
	os.MkdirAll(filepath.Dir(path), 0o755)
	os.WriteFile(path, []byte(antigravityUser), 0o600)
	a := antigravity(home)
	if err := a.Field("model").Set("magpie/anth/claude-sonnet-5"); err != nil {
		t.Fatal(err)
	}

	own := noticeAntigravityOwn.String()
	for _, w := range []string{"Antigravity under Providers", "Antigravity (agy TUI)", "Antigravity (local agy CLI)"} {
		if !strings.Contains(own, w) {
			t.Errorf("the notice doesn't name %q: %q", w, own)
		}
	}
	if !strings.Contains(a.Notice(), own) {
		t.Errorf("notice with no account: %q", a.Notice())
	}

	// an account of the Antigravity subscription
	signIn := func(on bool) {
		t.Helper()
		b, _ := json.Marshal([]map[string]any{{"agent": "antigravity", "user": "me@example.com", "on": on,
			"auth": map[string]any{"access_token": "a", "refresh_token": "r"}}})
		writeFile(t, filepath.Join(filepath.Dir(provider.Path()), "logins.json"), string(b))
	}
	signIn(true)
	if got := a.Notice(); got != noticeAntigravity.String() {
		t.Errorf("notice with an Antigravity account serving: %q", got)
	}
	// kept for switching the app's own sign-in, it answers nothing here
	if err := provider.SetAccountMode("antigravity", "me@example.com", provider.AccountModeSwitch); err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(a.Notice(), own) {
		t.Errorf("a switch-only account quieted the notice: %q", a.Notice())
	}
	if err := provider.SetAccountMode("antigravity", "me@example.com", "proxy"); err != nil {
		t.Fatal(err)
	}
	if got := a.Notice(); got != noticeAntigravity.String() {
		t.Errorf("notice with the account serving again: %q", got)
	}
	os.Remove(filepath.Join(filepath.Dir(provider.Path()), "logins.json"))
	if !strings.Contains(a.Notice(), own) {
		t.Errorf("notice with the account gone: %q", a.Notice())
	}

	// agy-tui on and signed in: the account's models are in the list
	const tui = "@magpie-community/opencode-agy-tui-auth@latest"
	writeFile(t, filepath.Join(settings.Dir(), "plugins.json"), `{"plugins":[{"spec":"`+tui+`"}]}`)
	writeFile(t, plugin.AuthPath(), `{"agy-tui":{"type":"success","key":"agy-tui:acct1","metadata":{"agyHome":"acct1"}}}`)
	plugin.UseCached([]plugin.Provider{{ID: "agy-tui", Spec: tui, Name: "Antigravity (agy TUI)",
		Models: []plugin.Model{{ID: "gemini-3.8-flash", Name: "Gemini 3.8 Flash"}}}})
	t.Cleanup(plugin.Settle)
	if n := len(provider.Logins("agy-tui")); n != 1 {
		t.Fatalf("the agy-tui account isn't read: %d", n)
	}
	if got := a.Notice(); got != noticeAntigravity.String() {
		t.Errorf("notice with agy-tui signed in: %q", got)
	}

	// agy-cli on and signed in, as its users have it: quiet too
	const spec = "@magpie-community/opencode-agy-cli-auth@latest"
	writeFile(t, filepath.Join(settings.Dir(), "plugins.json"), `{"plugins":[{"spec":"`+spec+`"}]}`)
	writeFile(t, plugin.AuthPath(), `{"agy-cli":{"type":"success","key":"agy:0123","metadata":{"email":"me@example.com"}}}`)
	plugin.UseCached([]plugin.Provider{{ID: "agy-cli", Spec: spec, Name: "Antigravity (local agy CLI)",
		Models: []plugin.Model{{ID: "gemini-3.8-flash", Name: "Gemini 3.8 Flash"}}}})
	if n := len(provider.Logins("agy-cli")); n != 1 {
		t.Fatalf("the agy-cli account isn't read: %d", n)
	}
	if got := a.Notice(); got != noticeAntigravity.String() {
		t.Errorf("notice with agy-cli signed in: %q", got)
	}
}
