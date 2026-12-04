package provider

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"sort"
	"strings"
	"sync"

	"github.com/yetone/magpie/internal/plugin"
)

const (
	AgyCLIID      = "agy-cli"
	AgyCLIPackage = "@magpie-community/opencode-agy-cli-auth"
)

// ErrAgyCLIRequired is returned when selecting or executing Antigravity ACP
// direct mode without the agy-cli plugin installed and enabled.
var ErrAgyCLIRequired = errors.New("Antigravity ACP direct requires the agy-cli plugin (" + AgyCLIPackage + "). Install and enable it in Plugins first.")

var (
	agyCLITestMu    sync.RWMutex
	agyCLITestSet   bool
	agyCLITestProv  *plugin.Provider
	agyCLITestFetch func(plugin.Provider, string, *http.Request) (*http.Response, error)
	agyCLITestKeys  map[string]string

	agyEnsureMu sync.Mutex
)

// AgyCLIForTest overrides agy-cli plugin discovery and transport for unit tests.
// Pass pp == nil to simulate the agy-cli plugin being absent.
func AgyCLIForTest(pp *plugin.Provider, fetch func(plugin.Provider, string, *http.Request) (*http.Response, error), keys map[string]string) func() {
	agyCLITestMu.Lock()
	prevSet, prevProv, prevFetch, prevKeys := agyCLITestSet, agyCLITestProv, agyCLITestFetch, agyCLITestKeys
	agyCLITestSet, agyCLITestProv, agyCLITestFetch, agyCLITestKeys = true, pp, fetch, keys
	agyCLITestMu.Unlock()
	return func() {
		agyCLITestMu.Lock()
		agyCLITestSet, agyCLITestProv, agyCLITestFetch, agyCLITestKeys = prevSet, prevProv, prevFetch, prevKeys
		agyCLITestMu.Unlock()
	}
}

func agyCLIProvider() (plugin.Provider, bool) {
	agyCLITestMu.RLock()
	if agyCLITestSet {
		pp := agyCLITestProv
		agyCLITestMu.RUnlock()
		if pp == nil {
			return plugin.Provider{}, false
		}
		return *pp, true
	}
	agyCLITestMu.RUnlock()
	return PluginOf(PluginID(AgyCLIID))
}

// AgyCLIPluginInstalled reports whether the agy-cli plugin
// (@magpie-community/opencode-agy-cli-auth) is installed, enabled, and loaded.
func AgyCLIPluginInstalled() bool {
	_, ok := agyCLIProvider()
	return ok
}

func agyWho(a map[string]any) string {
	who := str(a["accountId"])
	if who == "" {
		if md, ok := a["metadata"].(map[string]any); ok {
			who = str(md["email"])
		}
	}
	if who == "" {
		who = str(a["email"])
	}
	return strings.ToLower(strings.TrimSpace(who))
}

func agyKeyBefore(a, b string) bool {
	ah, bh := strings.Contains(a, "#"), strings.Contains(b, "#")
	if ah != bh {
		return !ah
	}
	return a < b
}

// agyAccountKeyFor finds the agy-cli plugin auth key matching email user.
func agyAccountKeyFor(user string) string {
	want := strings.ToLower(strings.TrimSpace(user))
	if want == "" {
		return ""
	}
	agyCLITestMu.RLock()
	if agyCLITestSet {
		k := agyCLITestKeys[want]
		agyCLITestMu.RUnlock()
		return k
	}
	agyCLITestMu.RUnlock()
	auths := plugin.Auths(AgyCLIID)
	keys := make([]string, 0, len(auths))
	for k := range auths {
		keys = append(keys, k)
	}
	sort.Slice(keys, func(i, j int) bool { return agyKeyBefore(keys[i], keys[j]) })
	for _, k := range keys {
		if agyWho(auths[k]) == want {
			return k
		}
	}
	return ""
}

// EnsureAgyCLIAccount ensures built-in Antigravity account user exists in the
// agy-cli plugin's auth store (with its own isolated agy home) and returns its
// plugin account key. If already signed in / imported in agy-cli, it returns
// immediately without re-importing.
func EnsureAgyCLIAccount(ctx context.Context, user string) (string, error) {
	pp, ok := agyCLIProvider()
	if !ok {
		return "", ErrAgyCLIRequired
	}
	if k := agyAccountKeyFor(user); k != "" {
		return k, nil
	}
	agyEnsureMu.Lock()
	defer agyEnsureMu.Unlock()
	if k := agyAccountKeyFor(user); k != "" {
		return k, nil
	}
	if !pp.Importable {
		return "", fmt.Errorf("Antigravity ACP direct requires %s with account import support (update the agy-cli plugin in Plugins, or sign in to %s in agy-cli)", AgyCLIPackage, user)
	}
	want := accountKey(user)
	var found *googleLogin
	for _, g := range googleLogins("antigravity") {
		if accountKey(g.User) == want {
			g := g
			found = &g
			break
		}
	}
	if found == nil || found.acct.auth.RefreshToken == "" {
		return "", fmt.Errorf("Antigravity account %q has no Google OAuth token to import into agy-cli", user)
	}
	if pp.CLI != nil {
		if installed, err := plugin.CLIInstalled(ctx, AgyCLIID); err == nil && !installed {
			if err := plugin.InstallCLI(ctx, AgyCLIID); err != nil {
				return "", fmt.Errorf("installing %s CLI for Antigravity ACP direct failed: %w", pp.CLI.Name, err)
			}
		}
	}
	a := found.acct.auth
	payload, err := json.Marshal([]map[string]any{{
		"type":      "oauth",
		"refresh":   a.RefreshToken + "|" + a.Project,
		"access":    a.AccessToken,
		"expires":   a.Expiry,
		"accountId": found.User,
	}})
	if err != nil {
		return "", err
	}
	results, err := plugin.ImportFiles(ctx, AgyCLIID, []string{string(payload)})
	if err != nil {
		return "", fmt.Errorf("importing Antigravity account %q into agy-cli failed: %w", user, err)
	}
	for _, r := range results {
		if (r.Status == "added" || r.Status == "updated") && r.Account != "" {
			forgetAccountCaches()
			return r.Account, nil
		}
		if r.Error != "" {
			return "", fmt.Errorf("agy-cli rejected Antigravity account %q: %s", user, r.Error)
		}
	}
	if k := agyAccountKeyFor(user); k != "" {
		forgetAccountCaches()
		return k, nil
	}
	return "", fmt.Errorf("agy-cli did not import Antigravity account %q", user)
}

func acpErrorResponse(req *http.Request, msg string) *http.Response {
	body, _ := json.Marshal(map[string]any{
		"type": "error",
		"error": map[string]any{
			"type":    "api_error",
			"message": msg,
		},
	})
	return &http.Response{
		StatusCode: http.StatusNotImplemented,
		Status:     fmt.Sprintf("%d %s", http.StatusNotImplemented, http.StatusText(http.StatusNotImplemented)),
		Header:     http.Header{"Content-Type": []string{"application/json"}},
		Body:       io.NopCloser(bytes.NewReader(body)),
		Request:    req,
	}
}

// AsAgyACP returns a copy of Antigravity account provider p routed through
// local agy CLI / ACP via the agy-cli plugin. It keeps p.ID ("antigravity")
// and Account.User for usage/trace attribution, and NEVER falls back to
// built-in Code Assist HTTP if the agy-cli plugin is missing or refuses the account.
func (p Provider) AsAgyACP() Provider {
	if p.Account == nil {
		return p
	}
	user := p.Account.User
	a := *p.Account
	a.Agent = "plugin"
	a.Stream = true
	a.codeAssist = ""
	a.body = nil
	a.sign = func(ctx context.Context, req *http.Request, body []byte) error { return nil }

	out := p
	out.Account = &a
	out.Chat, out.Responses, out.Anthropic = "", "", ""

	pp, ok := agyCLIProvider()
	if !ok {
		dummy := plugin.Provider{ID: AgyCLIID, Name: "Antigravity (agy CLI)"}
		a.plugin = &dummy
		a.pluginKey = ""
		out.Anthropic = pluginBase + AgyCLIID
		a.transport = func(req *http.Request) (*http.Response, error) {
			return acpErrorResponse(req, ErrAgyCLIRequired.Error()), nil
		}
		return out
	}

	a.plugin = &pp
	acctKey := agyAccountKeyFor(user)
	a.pluginKey = acctKey
	for _, m := range pp.Models {
		switch pluginProtocol(pp.ID, m) {
		case Chat:
			out.Chat = pluginBase + pp.ID + "/v1"
		case Responses:
			out.Responses = pluginBase + pp.ID + "/v1"
		case Anthropic:
			out.Anthropic = pluginBase + pp.ID
		case CodeAssist:
			a.codeAssist = pluginBase + pp.ID
		}
	}
	if out.Chat == "" && out.Responses == "" && out.Anthropic == "" && a.codeAssist == "" {
		out.Anthropic = pluginBase + pp.ID
	}
	out.Searches = pp.Searches

	a.transport = func(req *http.Request) (*http.Response, error) {
		key := acctKey
		if key == "" {
			var err error
			key, err = EnsureAgyCLIAccount(out.Via(req.Context()), user)
			if err != nil {
				return acpErrorResponse(req, err.Error()), nil
			}
			acctKey = key
			a.pluginKey = key
		}
		agyCLITestMu.RLock()
		testFetch := agyCLITestFetch
		agyCLITestMu.RUnlock()
		if testFetch != nil {
			return testFetch(pp, key, req)
		}
		return pluginFetch(pp, key, req)
	}
	return out
}
