package provider

import (
	"context"
	"math"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

// agy 1.6.1's command envelope, with different readings from the AI Code
// fixture for the same account. The CLI's diagnostics go to stderr.
const agyTestUsage = `{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[
 {"name":"Gemini Models","description":"Models within this group: Gemini Flash, Gemini Pro","buckets":[
  {"id":"gemini-weekly","window":"weekly","remaining_fraction":0.2925,"reset_time":"2099-12-25T14:35:27Z"},
  {"id":"gemini-5h","window":"5h","remaining_fraction":0.9564,"reset_time":"2099-12-21T18:51:48Z"}]},
 {"name":"Claude and GPT models","buckets":[
  {"id":"3p-weekly","window":"weekly","remaining_fraction":1},
  {"id":"3p-5h","window":"5h","remaining_fraction":1}]}
]}}}`

func TestAgyUsageQuota(t *testing.T) {
	for _, expired := range []bool{false, true} {
		name, expiry := "live", time.Now().Add(time.Hour)
		if expired {
			name, expiry = "expired", time.Now().Add(-time.Hour)
		}
		t.Run(name, func(t *testing.T) {
			agySignInWorld(t, &fakeAgySignIn{})
			counter := filepath.Join(t.TempDir(), "calls")
			t.Setenv("TEST_AGY_CALLS", counter)
			fakeAgyCLI(t, `set -eu
[ "$*" = 'usage --json' ]
[ "$AGY_CLI_FORCE_FILE_TOKEN_STORAGE" = 1 ]
tok="$HOME/.gemini/antigravity-cli/antigravity-oauth-token-unified"
[ -f "$tok-session" ]
grep -q '1//uni' "$tok"
echo call >> "$TEST_AGY_CALLS"
echo 'diagnostic' >&2
printf '%s' '`+agyUnifiedValue("u@x.com", "1//uni", "at-u2", time.Now().Add(time.Hour))+`' > "$tok"
echo '`+agyTestUsage+`'`)
			g := googleAccount{app: antigravityApp.onClient(agyClientUnified), user: "u@x.com", auth: googleAuth{
				Client: agyClientUnified, AccessToken: "at-u", RefreshToken: "1//uni", Expiry: expiry.UnixMilli(),
			}}
			q := g.quota(context.Background(), "")
			if q.Error != "" {
				t.Fatal(q.Error)
			}
			want := map[string]float64{"Gemini · 7 days": 70.75, "Gemini · 5 hours": 4.36, "Claude & GPT · 7 days": 0, "Claude & GPT · 5 hours": 0}
			for _, w := range PooledWindows(q.Windows) {
				if used, ok := want[w.Name]; !ok || math.Abs(w.Used-used) > 0.001 {
					t.Errorf("%s reports %.3f%% used, want %.3f%%", w.Name, w.Used, used)
				}
				if w.Name == "Gemini · 7 days" && (w.ResetsAt == nil || w.ResetsAt.UTC().Format(time.RFC3339) != "2099-12-25T14:35:27Z") {
					t.Error("lost CLI reset time")
				}
				delete(want, w.Name)
			}
			if len(want) != 0 {
				t.Errorf("missing pools: %v", want)
			}
			models := 0
			for _, w := range q.Windows {
				if w.Model != "" && w.Family == "Gemini" {
					models++
					if w.Pool != "Gemini" || math.Abs(w.Used-4.36) > 0.001 {
						t.Errorf("routing has %s %.3f%% for %s", w.Pool, w.Used, w.Model)
					}
				}
			}
			if models == 0 {
				t.Error("lost per-model readings")
			}
			if calls, _ := os.ReadFile(counter); string(calls) != "call\n" {
				t.Fatalf("calls = %q, want one even when renewing", calls)
			}
		})
	}
}

// An exhausted week may be the only active window for a model family.
// A separate model with its own allowance must stay usable in that case.
func TestAgyUsageSpentWeek(t *testing.T) {
	const report = `{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[
	 {"name":"Gemini Models","buckets":[{"window":"weekly"},{"window":"5h","disabled":true}]},
	 {"name":"Gemini 4 Argon","buckets":[{"window":"weekly","remaining_fraction":0.75}]},
	 {"name":"Claude and GPT models","buckets":[{"window":"5h","remaining_fraction":1},{"window":"weekly","remaining_fraction":0}]}
	]}}}`
	groups, err := agyUsageGroups([]byte(report))
	if err != nil {
		t.Fatal(err)
	}
	pools := (googleAccount{}).poolsFromGroups(groups, nil)
	var infos []googleModelInfo
	for _, id := range []string{"gemini-3-flash", "gemini-4-argon-high", "claude-sonnet", "gpt-oss", "other"} {
		var mi googleModelInfo
		mi.ID = id
		infos = append(infos, mi)
	}
	models := agyModelWindows(infos, pools)
	want := map[string]float64{"gemini-3-flash": 100, "gemini-4-argon-high": 25, "claude-sonnet": 100, "gpt-oss": 100}
	for _, w := range models {
		if used, ok := want[w.Model]; !ok || w.Used != used || w.Aside || w.Span != 7*24*time.Hour {
			t.Errorf("wrong routing window: %+v", w)
		}
		delete(want, w.Model)
	}
	if len(want) != 0 {
		t.Errorf("missing routing windows: %v", want)
	}
	shown := PooledWindows(append(models, pools...))
	if len(shown) != 4 || shown[0].Name != "Gemini · 7 days" || shown[0].Used != 100 {
		t.Fatalf("wrong displayed windows: %+v", shown)
	}
}

// A quota request can finish after the user imported a replacement
// sign-in for the same email. Its renewal belongs to the old sign-in.
func TestAgyUsageAfterReimport(t *testing.T) {
	agySignInWorld(t, &fakeAgySignIn{})
	g := googleAccount{app: antigravityApp.onClient(agyClientUnified), user: "u@x.com", auth: googleAuth{
		Client: agyClientUnified, RefreshToken: "1//previous",
	}}
	replacement := googleAuth{Client: agyClientUnified, RefreshToken: "1//replacement"}
	raw, err := agyUnifiedPayload(g.user, "", replacement)
	if err != nil {
		t.Fatal(err)
	}
	if err := addAgyUnifiedLogin(g.user, "", replacement, raw); err != nil {
		t.Fatal(err)
	}
	fakeAgyCLI(t, `set -eu
printf '%s' '`+agyUnifiedValue(g.user, g.auth.RefreshToken, "at-u2", time.Now().Add(time.Hour))+`' > "$HOME/.gemini/antigravity-cli/antigravity-oauth-token-unified"
echo '`+agyTestUsage+`'`)
	if q := g.quota(context.Background(), ""); q.Error != "" {
		t.Fatal(q.Error)
	}
	if agyUnifiedSaved(g.user) != raw {
		t.Fatal("the stale quota read overwrote the imported sign-in")
	}
}

func TestAgyUsageFailure(t *testing.T) {
	agySignInWorld(t, &fakeAgySignIn{})
	g := googleAccount{app: antigravityApp.onClient(agyClientUnified), user: "u@x.com", auth: googleAuth{
		Client: agyClientUnified, AccessToken: "at-u", RefreshToken: "1//uni", Expiry: time.Now().Add(time.Hour).UnixMilli(),
	}}
	for _, script := range []string{
		`echo '{bad json'`,
		`echo '{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[]}}}'`,
		`echo '` + strings.Replace(agyTestUsage, "0.2925", "1.2", 1) + `'`,
		`echo '` + strings.Replace(agyTestUsage, "2099-12-25T14:35:27Z", "bad date", 1) + `'`,
		`echo 'private diagnostic' >&2; exit 1`,
	} {
		fakeAgyCLI(t, script)
		q := g.quota(context.Background(), "")
		if q.Error == "" || strings.Contains(q.Error, "private diagnostic") || len(q.Windows) != 0 {
			t.Fatal("bad CLI reading reported as fresh quota or disclosed raw diagnostics")
		}
	}
}
