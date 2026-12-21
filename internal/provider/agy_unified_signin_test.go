package provider

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"
)

// findLogin is the Antigravity account user, as kept.
func findLogin(t *testing.T, user string) savedLogin {
	t.Helper()
	return loginOf(t, readLogins(), "antigravity", user)
}

// googleAuthOf is the sign-in l serves on.
func googleAuthOf(t *testing.T, l savedLogin) googleAuth {
	t.Helper()
	var a googleAuth
	if err := json.Unmarshal(l.Auth, &a); err != nil {
		t.Fatalf("%s's sign-in: %v", l.User, err)
	}
	return a
}

// A sign-in of agy's unified track is kept as agy keeps its own: its
// fields in agy's order, the expiry in local time, the plan's name when
// known and left out when not.
func TestAgyUnifiedPayloadIsAgysShape(t *testing.T) {
	ms := time.Date(2026, 12, 20, 10, 30, 0, 123000000, time.UTC).UnixMilli()
	a := googleAuth{AccessToken: "ya29.a", RefreshToken: "1//r", Expiry: ms, Client: agyClientUnified, Project: "p"}
	exp := time.UnixMilli(ms).Local().Format(time.RFC3339Nano)
	got, err := agyUnifiedPayload("u@x.com", "Google AI Pro", a)
	want := `{"token":{"access_token":"ya29.a","token_type":"Bearer","refresh_token":"1//r","expiry":"` + exp + `"},` +
		`"auth_method":"consumer","unified":true,"id_token_email":"u@x.com","tier_display_name":"Google AI Pro"}`
	if err != nil || got != want {
		t.Fatalf("payload\n got %s (%v)\nwant %s", got, err, want)
	}
	if at, err := time.Parse(time.RFC3339Nano, exp); err != nil || !at.Equal(time.UnixMilli(ms)) {
		t.Fatalf("expiry %q reads as %v (%v)", exp, at, err)
	}
	got, _ = agyUnifiedPayload("u@x.com", "", a)
	if strings.Contains(got, "tier_display_name") || !agyUnified(got) {
		t.Fatalf("no plan: %s", got)
	}
	if s, ok := agyUnifiedOf(got); !ok || s.Email != "u@x.com" || s.refreshToken() != "1//r" || s.accessToken() != "ya29.a" {
		t.Fatalf("magpie reads it as %+v", s)
	}
	if _, err := agyUnifiedPayload("u@x.com", "", googleAuth{AccessToken: "x"}); err == nil {
		t.Fatal("a sign-in with no refresh token made a payload")
	}
}

// fakeAgySignIn is Google (legacy OAuth + AI Code API) for Antigravity tests.
type fakeAgySignIn struct {
	mu        sync.Mutex
	exchanges []string // the client id each legacy code was traded under
	loads     []string // loadCodeAssist's Authorization
	onboards  int
	legacyWho string // whose the legacy client's sign-in is
}

func (f *fakeAgySignIn) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	f.mu.Lock()
	defer f.mu.Unlock()
	b, _ := io.ReadAll(r.Body)
	switch {
	case r.URL.Path == "/token":
		form, _ := url.ParseQuery(string(b))
		client, secret := form.Get("client_id"), form.Get("client_secret")
		if client != antigravityApp.clientID || secret != antigravityApp.clientSecret {
			w.WriteHeader(401)
			io.WriteString(w, `{"error":"invalid_client"}`)
			return
		}
		if form.Get("grant_type") == "authorization_code" && form.Get("code") == "code-l" &&
			form.Get("code_verifier") != "" && form.Get("redirect_uri") != "" {
			f.exchanges = append(f.exchanges, client)
			io.WriteString(w, `{"access_token":"at-l","refresh_token":"1//leg","expires_in":3599,"token_type":"Bearer"}`)
			return
		}
		w.WriteHeader(400)
		io.WriteString(w, `{"error":"invalid_grant"}`)
	case r.URL.Path == "/userinfo":
		switch r.Header.Get("Authorization") {
		case "Bearer at-l":
			who := f.legacyWho
			if who == "" {
				who = "u@x.com"
			}
			json.NewEncoder(w).Encode(map[string]string{"email": who})
		case "Bearer at-u", "Bearer at-u2":
			io.WriteString(w, `{"email":"u@x.com"}`)
		default:
			w.WriteHeader(401)
		}
	case strings.HasSuffix(r.URL.Path, ":loadCodeAssist"):
		f.loads = append(f.loads, r.Header.Get("Authorization"))
		io.WriteString(w, `{"cloudaicompanionProject":"proj-l","currentTier":{"id":"standard-tier","name":"Gemini Code Assist"},"paidTier":{"id":"g1-pro-tier","name":"Google AI Pro"}}`)
	case strings.HasSuffix(r.URL.Path, ":onboardUser"):
		f.onboards++
		w.WriteHeader(500)
	case strings.HasSuffix(r.URL.Path, "/v1alpha:fetchConfig"):
		io.WriteString(w, `{"availableExperiences":[`+
			`{"name":"claude-sonnet-5-5-low","model":{"modelId":"claude-sonnet-5-5","displayName":"Claude Sonnet 5.5 (Low)","inputTokenLimit":1000000,"outputTokenLimit":128000,"supportedFeatures":["IMAGE_INPUT"]}},`+
			`{"name":"gemini-3-flash","model":{"modelId":"gemini-3.5-flash-lite","displayName":"Gemini 3 Flash","inputTokenLimit":1048576,"outputTokenLimit":65536,"supportedFeatures":["IMAGE_INPUT"]}},`+
			`{"name":"gemini-2.5-flash","model":{"modelId":"gemini-3.5-flash-lite","displayName":"Gemini 3.5 Flash Lite","inputTokenLimit":1048576,"outputTokenLimit":65536}},`+
			`{"name":"gemini-3.5-flash-lite","model":{"modelId":"gemini-3.5-flash-lite","displayName":"Gemini 3.5 Flash Lite","inputTokenLimit":1048576,"outputTokenLimit":65536}}`+
			`],"agySurfaceConfig":{"agentExperiences":{"experienceNames":["claude-sonnet-5-5-low"]},"tieredFlashExperiences":{"experienceNames":["gemini-3-flash"]}}}`)
	case strings.HasSuffix(r.URL.Path, "/v1alpha:fetchQuotaStatus"):
		reset5h := time.Now().Add(4 * time.Hour).UTC().Format(time.RFC3339)
		resetWk := time.Now().Add(6 * 24 * time.Hour).UTC().Format(time.RFC3339)
		io.WriteString(w, `{"buckets":[`+
			`{"remainingFraction":0.8,"resetTime":"`+reset5h+`","model":{"modelId":"claude-sonnet-5-5","displayName":"Claude Sonnet 5.5"}},`+
			`{"remainingFraction":0.9,"resetTime":"`+reset5h+`","model":{"modelId":"gemini-3.5-flash-lite","displayName":"Gemini 3.5 Flash Lite"}}`+
			`],"quotaSummary":{"groups":[`+
			`{"displayName":"Gemini Models","description":"Models within this group: Gemini Flash, Gemini Pro","buckets":[`+
			`{"bucketId":"gemini-weekly","displayName":"Weekly Limit Remaining","refreshWindowLabel":"weekly","remainingFraction":0.95,"resetTime":"`+resetWk+`"},`+
			`{"bucketId":"gemini-5h","displayName":"Five Hour Limit Remaining","refreshWindowLabel":"5h","remainingFraction":0.9,"resetTime":"`+reset5h+`"}]},`+
			`{"displayName":"Claude and GPT models","description":"Models within this group: Claude Opus, Claude Sonnet, GPT-OSS","buckets":[`+
			`{"bucketId":"3p-weekly","displayName":"Weekly Limit Remaining","refreshWindowLabel":"weekly","remainingFraction":0.85,"resetTime":"`+resetWk+`"},`+
			`{"bucketId":"3p-5h","displayName":"Five Hour Limit Remaining","refreshWindowLabel":"5h","remainingFraction":0.8,"resetTime":"`+reset5h+`"}]}]}}`)
	case strings.HasSuffix(r.URL.Path, "latest-arm64-mac.yml"):
		io.WriteString(w, "version: 3.1.4\n")
	default:
		http.NotFound(w, r)
	}
}

// agySignInWorld is a home of its own with Google faked by f and no real
// `agy` binary picked up unless installed via fakeAgyCLI.
func agySignInWorld(t *testing.T, f *fakeAgySignIn) {
	t.Helper()
	googleSandbox(t, &fakeGoogle{})
	srv := httptest.NewServer(f)
	t.Cleanup(srv.Close)
	old := []string{googleTokenURL, codeAssistProd, codeAssistDaily, aicodeBase, googleUserInfoURL, googleAuthorizeURL, antigravityVersionURL}
	oldFind, oldRefresh := findAgyCLI, agyRefreshUnified
	googleTokenURL, codeAssistProd, codeAssistDaily, aicodeBase = srv.URL+"/token", srv.URL+"/prod", srv.URL+"/daily", srv.URL+"/aicode"
	googleUserInfoURL, googleAuthorizeURL, antigravityVersionURL = srv.URL+"/userinfo", srv.URL+"/authorize", srv.URL+"/latest-arm64-mac.yml"
	findAgyCLI = func() (agyCLI, bool) { return agyCLI{}, false }
	t.Cleanup(func() {
		agyLogins.Wait()
		googleTokenURL, codeAssistProd, codeAssistDaily, aicodeBase, googleUserInfoURL, googleAuthorizeURL, antigravityVersionURL = old[0], old[1], old[2], old[3], old[4], old[5], old[6]
		findAgyCLI, agyRefreshUnified = oldFind, oldRefresh
	})
}

// fakeAgyCLI writes an executable shell script acting as `agy` and wires
// findAgyCLI to it (Unix tests; Windows skips subprocess shell scripts).
func fakeAgyCLI(t *testing.T, script string) string {
	t.Helper()
	if runtime.GOOS == "windows" {
		t.Skip("POSIX shell fake agy script")
	}
	p := filepath.Join(t.TempDir(), "agy")
	if err := os.WriteFile(p, []byte("#!/bin/sh\n"+script+"\n"), 0o755); err != nil {
		t.Fatal(err)
	}
	findAgyCLI = func() (agyCLI, bool) { return agyCLI{path: p}, true }
	return p
}

// noFollow is a browser that shows a redirect rather than going on.
var noFollow = &http.Client{CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }}

// consent is the browser coming back from Google's consent page at
// authorize with code.
func consent(t *testing.T, authorize, code string) *http.Response {
	t.Helper()
	u, err := url.Parse(authorize)
	if err != nil {
		t.Fatal(err)
	}
	q := u.Query()
	res, err := noFollow.Get(q.Get("redirect_uri") + "?" + url.Values{"code": {code}, "state": {q.Get("state")}}.Encode())
	if err != nil {
		t.Fatal(err)
	}
	res.Body.Close()
	return res
}

func waitSignIn(t *testing.T, id string) SignInState {
	t.Helper()
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	st, err := WaitSignIn(ctx, id)
	if err != nil {
		t.Fatal(err)
	}
	return st
}

// When `agy` is installed, Antigravity sign-in delegates to `agy login` in
// an isolated temp home with AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1, capturing
// the unified token file it writes and storing it as a unified account with
// zero unified OAuth secret in magpie.
func TestAgySignInDelegatesToAgyCLI(t *testing.T) {
	f := &fakeAgySignIn{}
	agySignInWorld(t, f)
	exp := time.Now().Add(time.Hour).UTC().Format(time.RFC3339)
	t.Setenv("DISPLAY", "")
	t.Setenv("WAYLAND_DISPLAY", "")
	fakeAgyCLI(t, `
if [ "$AGY_CLI_FORCE_FILE_TOKEN_STORAGE" != "1" ]; then
  echo "missing AGY_CLI_FORCE_FILE_TOKEN_STORAGE" >&2
  exit 1
fi
echo "Open this URL in a browser to sign in with Google:"
echo "  https://accounts.google.com/o/oauth2/auth?client_id=fake&state=s1"
echo "Paste the authorization code (or full callback URL) and press Enter:"
read -r code
if [ "$code" != "auth-code-123" ]; then
  echo "bad code: $code" >&2
  exit 1
fi
dir="$HOME/.gemini/antigravity-cli"
mkdir -p "$dir"
printf '{"token":{"access_token":"at-u","token_type":"Bearer","refresh_token":"1//uni","expiry":"`+exp+`"},"auth_method":"consumer","unified":true,"id_token_email":"u@x.com","tier_display_name":"Google AI Pro"}' > "$dir/antigravity-oauth-token-unified"
: > "$dir/antigravity-oauth-token-unified-session"
echo "Signed in as u@x.com"
`)
	st, err := StartSignIn("antigravity")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { CancelSignIn(st.ID) })
	if !strings.HasPrefix(st.URL, "https://accounts.google.com/o/oauth2/auth") || !st.PasteCode || st.Opened {
		t.Fatalf("unexpected sign-in state: %+v", st)
	}
	if err := SubmitSignInCallback(st.ID, "auth-code-123"); err != nil {
		t.Fatalf("SubmitSignInCallback: %v", err)
	}
	done := waitSignIn(t, st.ID)
	if done.State != "done" || done.User != "u@x.com" || done.Plan != "Google AI Pro" {
		t.Fatalf("sign-in ended %+v", done)
	}
	l := findLogin(t, "u@x.com")
	if a := googleAuthOf(t, l); a.Client != agyClientUnified || a.RefreshToken != "1//uni" || a.Project != "" {
		t.Fatalf("serves on %+v", a)
	}
	s, ok := agyUnifiedOf(l.AgyUnified)
	if !ok || s.Email != "u@x.com" || s.refreshToken() != "1//uni" || s.accessToken() != "at-u" {
		t.Fatalf("unified sign-in kept as %q", l.AgyUnified)
	}
}

// Without `agy` installed, Antigravity sign-in falls back to Antigravity's
// own OAuth client cleanly.
func TestAgySignInFallsBackToLegacyWithoutAgyCLI(t *testing.T) {
	f := &fakeAgySignIn{}
	agySignInWorld(t, f)
	st, err := StartSignIn("antigravity")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { CancelSignIn(st.ID) })
	u, _ := url.Parse(st.URL)
	if u.Query().Get("client_id") != antigravityApp.clientID {
		t.Fatalf("client_id = %q, want legacy client", u.Query().Get("client_id"))
	}
	if res := consent(t, st.URL, "code-l"); res.StatusCode != http.StatusOK {
		t.Fatalf("callback answered %d", res.StatusCode)
	}
	if done := waitSignIn(t, st.ID); done.State != "done" || done.User != "u@x.com" {
		t.Fatalf("sign-in ended %+v", done)
	}
	if a := googleAuthOf(t, findLogin(t, "u@x.com")); a.Client != "" || a.RefreshToken != "1//leg" {
		t.Fatalf("serves on %+v", a)
	}
}

// With the temporary choice for agy 1.5.29 and older on and `agy` installed,
// the sign-in finishes Antigravity's older client first and chains `agy
// login` for the unified sign-in right after it.
func TestAgySignInChainsLegacyThenAgyCLIWhenAsked(t *testing.T) {
	f := &fakeAgySignIn{}
	agySignInWorld(t, f)
	exp := time.Now().Add(time.Hour).UTC().Format(time.RFC3339)
	t.Setenv("DISPLAY", "")
	t.Setenv("WAYLAND_DISPLAY", "")
	fakeAgyCLI(t, `
echo "https://accounts.google.com/o/oauth2/auth?client_id=fake&state=s2"
read -r code
dir="$HOME/.gemini/antigravity-cli"
mkdir -p "$dir"
printf '{"token":{"access_token":"at-u","token_type":"Bearer","refresh_token":"1//uni","expiry":"`+exp+`"},"auth_method":"consumer","unified":true,"id_token_email":"u@x.com"}' > "$dir/antigravity-oauth-token-unified"
: > "$dir/antigravity-oauth-token-unified-session"
`)
	if err := SetAgyLegacySignIn(true); err != nil || !AgyLegacySignIn() {
		t.Fatalf("choice not kept: %v", err)
	}
	st, err := StartSignIn("antigravity")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { CancelSignIn(st.ID) })
	res := consent(t, st.URL, "code-l")
	if res.StatusCode != http.StatusFound {
		t.Fatalf("first callback answered %d, want redirect to agy link", res.StatusCode)
	}
	if now, _ := SignInStatus(st.ID); now.State != "waiting" || !strings.Contains(now.URL, "state=s2") || !now.PasteCode {
		t.Fatalf("between the two: %+v", now)
	}
	if err := SubmitSignInCallback(st.ID, "code-u"); err != nil {
		t.Fatalf("second step paste: %v", err)
	}
	if done := waitSignIn(t, st.ID); done.State != "done" || done.User != "u@x.com" {
		t.Fatalf("sign-in ended %+v", done)
	}
	l := findLogin(t, "u@x.com")
	if a := googleAuthOf(t, l); a.Client != "" || a.RefreshToken != "1//leg" {
		t.Fatalf("serves on %+v", a)
	}
	if s, ok := agyUnifiedOf(l.AgyUnified); !ok || s.refreshToken() != "1//uni" {
		t.Fatalf("unified sign-in kept as %q", l.AgyUnified)
	}
	if err := SetAgyLegacySignIn(false); err != nil || AgyLegacySignIn() {
		t.Fatalf("choice not taken back: %v", err)
	}
}

// The second sign-in given to another account fails cleanly while keeping
// the first account's legacy sign-in untouched.
func TestAgySignInChainedMismatchFails(t *testing.T) {
	f := &fakeAgySignIn{}
	agySignInWorld(t, f)
	exp := time.Now().Add(time.Hour).UTC().Format(time.RFC3339)
	t.Setenv("DISPLAY", "")
	t.Setenv("WAYLAND_DISPLAY", "")
	fakeAgyCLI(t, `
echo "https://accounts.google.com/o/oauth2/auth?client_id=fake&state=s2"
read -r code
dir="$HOME/.gemini/antigravity-cli"
mkdir -p "$dir"
printf '{"token":{"access_token":"at-other","token_type":"Bearer","refresh_token":"1//other","expiry":"`+exp+`"},"auth_method":"consumer","unified":true,"id_token_email":"other@x.com"}' > "$dir/antigravity-oauth-token-unified"
: > "$dir/antigravity-oauth-token-unified-session"
`)
	if err := SetAgyLegacySignIn(true); err != nil {
		t.Fatal(err)
	}
	st, err := StartSignIn("antigravity")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { CancelSignIn(st.ID) })
	consent(t, st.URL, "code-l")
	_ = SubmitSignInCallback(st.ID, "code-u")
	done := waitSignIn(t, st.ID)
	if done.State != "failed" || !strings.Contains(done.Error, "other@x.com, not u@x.com") {
		t.Fatalf("sign-in ended %+v", done)
	}
	if a := googleAuthOf(t, findLogin(t, "u@x.com")); a.RefreshToken != "1//leg" {
		t.Fatalf("u@x.com serves on %+v", a)
	}
	for _, l := range readLogins() {
		if l.User == "other@x.com" {
			t.Fatal("the other account was added")
		}
	}
}

// agy 1.6.1 can report a signed-in account without renewing it. The
// authenticated usage request must leave a fresh token in the isolated home.
func TestAgyRefreshUnifiedCLI(t *testing.T) {
	f := &fakeAgySignIn{}
	agySignInWorld(t, f)
	future := time.Now().Add(time.Hour).UTC().Format(time.RFC3339)
	fakeAgyCLI(t, `
set -eu
if [ "$*" = "login --status" ]; then
  echo 'Signed in as u@x.com'
  exit 0
fi
[ "$*" = "usage --json" ]
[ . -ef "$HOME" ]
[ "$AGY_CLI_FORCE_FILE_TOKEN_STORAGE" = 1 ]
tok="$HOME/.gemini/antigravity-cli/antigravity-oauth-token-unified"
[ -f "$tok-session" ]
if grep -q '"1//revoked"' "$tok"; then
  echo "Error: not signed in (saved credentials are expired or revoked); run 'agy login' to sign in" >&2
  exit 1
fi
if ! grep -q '"2000-01-01T00:00:00Z"' "$tok"; then
  echo "expiry was not forced into the past" >&2
  exit 2
fi
printf '{"token":{"access_token":"at-refreshed","token_type":"Bearer","refresh_token":"1//uni","expiry":"`+future+`"},"auth_method":"consumer","unified":true,"id_token_email":"u@x.com"}' > "$tok"
echo '{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[]}}}'
`)
	in := agyUnifiedValue("u@x.com", "1//uni", "at-old", time.Now().Add(time.Hour))
	got, err := agyRefreshUnifiedCLI(context.Background(), in)
	if err != nil {
		t.Fatalf("agyRefreshUnifiedCLI: %v", err)
	}
	s, ok := agyUnifiedOf(got)
	if !ok || s.accessToken() != "at-refreshed" || s.refreshToken() != "1//uni" {
		t.Fatalf("refreshed = %q", got)
	}
	// revoked token becomes a 400 tokenRefused
	rev := agyUnifiedValue("u@x.com", "1//revoked", "at-old", time.Now().Add(-time.Hour))
	_, err = agyRefreshUnifiedCLI(context.Background(), rev)
	var refused *tokenRefused
	if !errors.As(err, &refused) || refused.status != http.StatusBadRequest {
		t.Fatalf("revoked err = %v, want 400 tokenRefused", err)
	}
	// A status-only success that leaves the forced expiry behind cannot
	// prove a renewal, nor can a fresh sign-in for a different account.
	for _, tc := range []struct{ name, script string }{
		{"unchanged", `exit 0`},
		{"another account", `printf '%s' '` + agyUnifiedValue("other@x.com", "1//other", "at-other", time.Now().Add(time.Hour)) + `' > "$HOME/.gemini/antigravity-cli/antigravity-oauth-token-unified"`},
	} {
		fakeAgyCLI(t, tc.script)
		if _, err := agyRefreshUnifiedCLI(context.Background(), in); err == nil {
			t.Errorf("accepted %s on renewal", tc.name)
		}
	}
}

// Signing an account in on the unified track again keeps the sign-in from
// before it serves on, the unified one taken beside it; one Google refused
// gives way to the unified one.
func TestAgyUnifiedSignInBesideTheOneFromBefore(t *testing.T) {
	googleSandbox(t, &fakeGoogle{})
	if err := addGoogleLogin("antigravity", "u@x.com", "Google AI Pro", googleAuth{RefreshToken: "1//leg", Project: "proj-l"}); err != nil {
		t.Fatal(err)
	}
	uni := googleAuth{AccessToken: "at-u", RefreshToken: "1//uni", Expiry: time.Now().Add(time.Hour).UnixMilli(), Client: agyClientUnified}
	raw, _ := agyUnifiedPayload("u@x.com", "", uni)
	if err := addAgyUnifiedLogin("u@x.com", "", uni, raw); err != nil {
		t.Fatal(err)
	}
	l := findLogin(t, "u@x.com")
	if a := googleAuthOf(t, l); a.RefreshToken != "1//leg" || l.AgyUnified != raw || l.Plan != "Google AI Pro" {
		t.Fatalf("kept %+v, unified %q, plan %q", a, l.AgyUnified, l.Plan)
	}
	if err := editSideLogin("antigravity", "u@x.com", func(ls []savedLogin, i int) ([]savedLogin, error) {
		ls[i].Refused = revokedPrefix + "invalid_grant"
		return ls, nil
	}); err != nil {
		t.Fatal(err)
	}
	if err := addAgyUnifiedLogin("u@x.com", "", uni, raw); err != nil {
		t.Fatal(err)
	}
	l = findLogin(t, "u@x.com")
	if a := googleAuthOf(t, l); a.Client != agyClientUnified || a.RefreshToken != "1//uni" || l.Refused != "" {
		t.Fatalf("after a refusal: %+v, refused %q", a, l.Refused)
	}
}

// An account signed in on the unified track alone serves through Google's
// AI Code API (aicodeBase): its expired token renewed via agyRefreshUnified,
// no loadCodeAssist or onboardUser called, its request unwrapped to direct
// Gemini JSON with aicode.experience, and sent to
// /v1beta:streamGenerateContent?alt=sse.
func TestAgyUnifiedOnlyAccountSignsRequests(t *testing.T) {
	f := &fakeAgySignIn{}
	agySignInWorld(t, f)
	var refreshes atomic.Int32
	agyRefreshUnified = func(_ context.Context, raw string) (string, error) {
		refreshes.Add(1)
		return agyUnifiedValue("u@x.com", "1//uni", "at-u2", time.Now().Add(time.Hour)), nil
	}
	auth, _ := json.Marshal(googleAuth{AccessToken: "at-old", RefreshToken: "1//uni", Expiry: time.Now().Add(-time.Hour).UnixMilli(), Client: agyClientUnified})
	g, ok := googleSaved("antigravity", savedLogin{Agent: "antigravity", User: "u@x.com", Auth: auth})
	if !ok || !g.app.unified() || g.app.base != aicodeBase {
		t.Fatalf("read as %+v", g.app)
	}
	p := googleProvider(g, "")
	body := []byte(`{"model":"claude-sonnet-5-5-low","request":{"contents":[{"role":"user","parts":[{"text":"hi"}]}]}}`)
	req := httptest.NewRequest(http.MethodPost, "http://x/v1internal:streamGenerateContent?alt=sse", bytes.NewReader(body))
	if err := p.Account.sign(context.Background(), req, body); err != nil {
		t.Fatalf("sign: %v", err)
	}
	if req.Header.Get("Authorization") != "Bearer at-u2" {
		t.Fatalf("sent with %q", req.Header.Get("Authorization"))
	}
	if want := aicodeBase + "/v1beta:streamGenerateContent?alt=sse"; req.URL.String() != want {
		t.Fatalf("URL = %q, want %q", req.URL.String(), want)
	}
	if refreshes.Load() != 1 {
		t.Fatalf("renewed %d times, want 1", refreshes.Load())
	}
	if len(f.loads) != 0 || f.onboards != 0 {
		t.Fatalf("loadCodeAssist %q, onboardUser %d", f.loads, f.onboards)
	}
	out, _ := io.ReadAll(req.Body)
	var sent map[string]any
	if err := json.Unmarshal(out, &sent); err != nil {
		t.Fatalf("body %s: %v", out, err)
	}
	ac, _ := sent["aicode"].(map[string]any)
	if ac["experience"] != "claude-sonnet-5-5-low" || sent["contents"] == nil {
		t.Fatalf("sent %s", out)
	}
	if _, wrapped := sent["request"]; wrapped {
		t.Fatalf("still wrapped as Code Assist: %s", out)
	}
	if _, hasProj := sent["project"]; hasProj {
		t.Fatalf("carried project: %s", out)
	}
	// legacy Code Assist with a project still names it, as before
	env2, _, err := codeAssistEnvelope("antigravity", body, "proj-l", geminiFlags{})
	if err != nil || !bytes.Contains(env2, []byte(`"project":"proj-l"`)) {
		t.Fatalf("with a project: %s, %v", env2, err)
	}
}

// Without the CLI a unified Antigravity account reads its models from
// aicode's fetchConfig and its pooled quotas from fetchQuotaStatus (refreshWindowLabel),
// without hitting Code Assist's "All Models" fallback; and poolsFromGroups
// drops an untimed "All Models" catch-all group so it never overflows one row.
func TestAgyUnifiedModelsAndQuotaFromAicode(t *testing.T) {
	f := &fakeAgySignIn{}
	agySignInWorld(t, f)
	auth, _ := json.Marshal(googleAuth{AccessToken: "at-u", RefreshToken: "1//uni", Expiry: time.Now().Add(time.Hour).UnixMilli(), Client: agyClientUnified})
	g, ok := googleSaved("antigravity", savedLogin{Agent: "antigravity", User: "u@x.com", Auth: auth})
	if !ok {
		t.Fatal("not read as unified")
	}
	ms, err := g.models(context.Background())
	if err != nil || len(ms) != 4 {
		t.Fatalf("models = %+v (%v)", ms, err)
	}
	if ms[0].ID != "claude-sonnet-5-5-low" || ms[1].ID != "gemini-3-flash" {
		t.Fatalf("picker order = %v, %v", ms[0].ID, ms[1].ID)
	}
	q := g.quota(context.Background(), "")
	if q.Error != "" {
		t.Fatalf("quota error: %s", q.Error)
	}
	pooled := PooledWindows(q.Windows)
	var names []string
	for _, w := range pooled {
		names = append(names, w.Name)
	}
	joined := strings.Join(names, ", ")
	for _, want := range []string{"Gemini · 5 hours", "Gemini · 7 days", "Claude & GPT · 5 hours", "Claude & GPT · 7 days"} {
		if !strings.Contains(joined, want) {
			t.Errorf("pooled windows %q missing %q", joined, want)
		}
	}
	if strings.Contains(joined, "All") {
		t.Errorf("unexpected All pool in %q", joined)
	}
	// Defense-in-depth: an untimed "All Models" group (Code Assist's shape for
	// unified tokens) produces no "All" pool windows.
	frac := 1.0
	allModels := []quotaSummaryGroup{{
		DisplayName: "All Models",
		Buckets: []quotaSummaryBucket{
			{BucketID: "gemini-4-carbon-medium", DisplayName: "Gemini 4 Carbon (Medium)", RemainingFraction: &frac},
			{BucketID: "gemini-4-carbon-high", DisplayName: "Gemini 4 Carbon (High)", RemainingFraction: &frac},
		},
	}}
	if got := g.poolsFromGroups(allModels, nil); len(got) != 0 {
		t.Fatalf("untimed All Models produced %+v", got)
	}
}

// A switch to an account signed in on the unified track alone writes its
// unified sign-in, renewed through agyRefreshUnified, and the flag; the
// entry from before, which it has nothing for, is left as it was.
func TestAgySwitchToAUnifiedOnlyAccountLeavesTheEntryFromBefore(t *testing.T) {
	old := agyValue("old@x.com", "ro", "acc-o", time.Now().Add(time.Hour))
	w, s, legacy, unified := agyUnifiedWorld(t, old)
	auth, _ := json.Marshal(googleAuth{AccessToken: "acc-b", RefreshToken: "ru-b", Expiry: time.Now().Add(-time.Hour).UnixMilli(), Client: agyClientUnified})
	if err := editSideLogin("antigravity", "b@x.com", func(ls []savedLogin, i int) ([]savedLogin, error) {
		ls[i].Auth = auth
		return ls, nil
	}); err != nil {
		t.Fatal(err)
	}
	if err := SwitchAgyLogin("b@x.com"); err != nil {
		t.Fatal(err)
	}
	if legacy.value != old || legacy.writeCount() != 0 {
		t.Fatalf("the entry from before became %q (%d writes)", legacy.value, legacy.writeCount())
	}
	n, ok := agyUnifiedOf(unified.value)
	if !ok || n.Email != "b@x.com" || n.refreshToken() != "ru-b" || n.accessToken() != "fresh-ru-b" || !agyFlagged(s.flag) {
		t.Fatalf("unified entry %q, flag %v", unified.value, agyFlagged(s.flag))
	}
	if w.uni.Load() != 1 {
		t.Fatalf("unified refresh asked %d times", w.uni.Load())
	}
	if live, err := s.Read(context.Background()); err != nil || live != unified.value {
		t.Fatalf("agy reads %q, %v", live, err)
	}
	if got := agyUnifiedSaved("b@x.com"); !sameAgySignIn(got, unified.value) {
		t.Fatalf("kept %q", got)
	}
}
