package provider

import (
	"context"
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"path/filepath"
	"runtime"
	"slices"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"github.com/yetone/magpie/internal/settings"
)

func TestAgyNoBrowserForPlatforms(t *testing.T) {
	home := t.TempDir()
	t.Setenv("HOME", home)
	t.Setenv("USERPROFILE", home)
	t.Setenv("XDG_CONFIG_HOME", filepath.Join(home, ".config"))
	t.Setenv("DISPLAY", ":0")
	t.Setenv("WAYLAND_DISPLAY", "")

	if !agyNoBrowserFor("windows", false) {
		t.Fatal("Windows must use --no-browser so agy never launches a blank profile under fake LOCALAPPDATA")
	}
	if !agyNoBrowserFor("android", false) {
		t.Fatal("Android/Termux must use --no-browser")
	}
	if !agyNoBrowserFor("linux", true) {
		t.Fatal("WSL must use --no-browser")
	}
	if agyNoBrowserFor("linux", false) {
		t.Fatal("native Linux with DISPLAY should still allow agyBrowserShim unless SignInLinkOnly is set")
	}
	if agyNoBrowserFor("darwin", false) {
		t.Fatal("native macOS should still allow agyBrowserShim unless SignInLinkOnly is set")
	}

	t.Setenv("DISPLAY", "")
	if !agyNoBrowserFor("linux", false) {
		t.Fatal("headless Linux must use --no-browser")
	}

	t.Setenv("DISPLAY", ":0")
	s := settings.Load()
	s.SignInLinkOnly = true
	if err := settings.Save(s); err != nil {
		t.Fatal(err)
	}
	if !agyNoBrowserFor("darwin", false) {
		t.Fatal("SignInLinkOnly must force --no-browser on all platforms")
	}
}

// On macOS and desktop Linux, agyBrowserShim swallows agy's own browser
// launch and startAgyCLISignIn leaves st.Opened = false so desktop openSignIn,
// magpie web's window.open, CLI, and chained 302 redirects open the URL in the
// user's real browser instead of launching on a remote host or swallowing errors.
func TestAgySignInShimmedLeavesOpenedFalse(t *testing.T) {
	if runtime.GOOS != "linux" && runtime.GOOS != "darwin" {
		t.Skip("shimmed desktop mode applies to Linux and macOS")
	}
	f := &fakeAgySignIn{}
	agySignInWorld(t, f)
	t.Setenv("DISPLAY", ":0")
	t.Setenv("WAYLAND_DISPLAY", "")
	fakeAgyCLI(t, `
echo "https://accounts.google.com/o/oauth2/auth?client_id=fake&redirect_uri=http%3A%2F%2Flocalhost%3A43210%2Foauth-callback&state=s1"
xdg-open "https://accounts.google.com/o/oauth2/auth?client_id=fake" >/dev/null 2>&1 || true
sleep 5
`)
	st, err := StartSignIn("antigravity")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { CancelSignIn(st.ID) })
	if st.Opened {
		t.Fatalf("shimmed sign-in must leave Opened=false for caller to open: %+v", st)
	}
	if st.PasteCode {
		t.Fatalf("shimmed sign-in must not set PasteCode=true: %+v", st)
	}
	if !st.PasteCallback {
		t.Fatalf("shimmed sign-in with localhost callback port must set PasteCallback=true: %+v", st)
	}
}

func TestAgySignInCapturesLiveAndFailedVerifyURL(t *testing.T) {
	f := &fakeAgySignIn{}
	agySignInWorld(t, f)
	t.Setenv("DISPLAY", "")
	t.Setenv("WAYLAND_DISPLAY", "")

	wantVerify := "https://accounts.google.com/signin/continue?sarp=1&scc=1"
	fakeAgyCLI(t, `
echo "Open this URL in a browser to sign in with Google:"
echo "  https://accounts.google.com/o/oauth2/auth?client_id=fake&state=s1"
echo "Paste the authorization code (or full callback URL) and press Enter:"
read -r code
echo "Please verify your account in your browser to continue:"
echo "  `+wantVerify+`"
echo "Validation failed: account needs verification" >&2
exit 1
`)
	st, err := StartSignIn("antigravity")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { CancelSignIn(st.ID) })
	if err := SubmitSignInCallback(st.ID, "code-1"); err == nil {
		t.Fatal("expected sign-in failure when verification is required")
	}
	done := waitSignIn(t, st.ID)
	if done.State != "failed" {
		t.Fatalf("state = %q, want failed", done.State)
	}
	if done.VerifyURL != wantVerify {
		t.Fatalf("VerifyURL = %q, want %q", done.VerifyURL, wantVerify)
	}
	if !strings.Contains(done.Error, wantVerify) {
		t.Fatalf("Error = %q, want verify URL preserved", done.Error)
	}
}

func TestAgySignInCapturesVerifyURLWhileWaiting(t *testing.T) {
	f := &fakeAgySignIn{}
	agySignInWorld(t, f)
	t.Setenv("DISPLAY", "")
	t.Setenv("WAYLAND_DISPLAY", "")

	wantVerify := "https://accounts.google.com/signin/continue?sarp=1&live=1"
	fakeAgyCLI(t, `
echo "https://accounts.google.com/o/oauth2/auth?client_id=fake&state=s1"
read -r code
echo "Please verify your account in your browser to continue:"
echo "  `+wantVerify+`"
sleep 5
exit 1
`)
	st, err := StartSignIn("antigravity")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { CancelSignIn(st.ID) })

	// Trigger the second phase without waiting for SubmitSignInCallback to time out.
	go func() { _ = SubmitSignInCallback(st.ID, "code-1") }()

	deadline := time.Now().Add(3 * time.Second)
	for time.Now().Before(deadline) {
		cur, ok := SignInStatus(st.ID)
		if ok && cur.VerifyURL == wantVerify {
			if cur.State != "waiting" {
				t.Fatalf("expected waiting state while agy is still running, got %q", cur.State)
			}
			return
		}
		time.Sleep(25 * time.Millisecond)
	}
	cur, _ := SignInStatus(st.ID)
	t.Fatalf("live VerifyURL not surfaced while waiting: %+v", cur)
}

func TestClassifyAgyCLIErrorPreservesDiagnosticsWithoutSecrets(t *testing.T) {
	verifyURL := "https://accounts.google.com/signin/continue?sarp=1&k=v"
	err := classifyAgyCLIError(
		[]byte("Validation failed:\nVerify account: "+verifyURL+"\n"),
		nil,
		io.EOF,
	)
	if gotLink, ok := Verification([]byte(err.Error())); !ok || gotLink != verifyURL {
		t.Fatalf("verify err = %v, want link %q", err, verifyURL)
	}

	tosErr := classifyAgyCLIError([]byte("403: This service has been disabled in this account for violation of Terms of Service."), nil, io.EOF)
	if !strings.Contains(strings.ToLower(tosErr.Error()), "violation of terms of service") {
		t.Fatalf("ToS err = %v", tosErr)
	}

	inactiveErr := classifyAgyCLIError([]byte(`{"error":{"code":"account_inactive","message":"account is not active"}}`), nil, io.EOF)
	if !strings.Contains(strings.ToLower(inactiveErr.Error()), "account_inactive") {
		t.Fatalf("inactive err = %v", inactiveErr)
	}

	secretErr := classifyAgyCLIError([]byte(`{"token":{"access_token":"ya29.secret","refresh_token":"1//secret","id_token":"eyJhbGciOiJub25lIn0.x.y"}} unexpected crash`), nil, io.EOF)
	if strings.Contains(secretErr.Error(), "ya29.secret") || strings.Contains(secretErr.Error(), "1//secret") || strings.Contains(secretErr.Error(), "eyJ") {
		t.Fatalf("leaked secret in error: %v", secretErr)
	}

	// Finding #3: standard Google OAuth PKCE URL containing code_challenge must
	// NEVER be misclassified as a verification URL.
	oauthURL := "https://accounts.google.com/o/oauth2/v2/auth?client_id=foo&code_challenge=abc&code_challenge_method=S256"
	pkceErr := classifyAgyCLIError([]byte("Open browser failed for "+oauthURL+"\n"), nil, io.EOF)
	if link, ok := Verification([]byte(pkceErr.Error())); ok || link != "" {
		t.Fatalf("OAuth PKCE URL falsely classified as verification: %v", pkceErr)
	}

	// Finding #4: prefixed embedded JSON with \u0026 + trailing fields must decode
	// cleanly to '&' without field bleed, and code:401 must keep status 401.
	jsonEscaped := `Error: {"error":{"code":403,"message":"Verify your account to continue.","details":[{"reason":"VALIDATION_REQUIRED","metadata":{"validation_url":"https://accounts.google.com/signin/continue?sarp=1\u0026scc=1"}}]},"extra":"ignored"} trailing text`
	escErr := classifyAgyCLIError([]byte(jsonEscaped), nil, io.EOF)
	if gotLink, ok := Verification([]byte(escErr.Error())); !ok || gotLink != "https://accounts.google.com/signin/continue?sarp=1&scc=1" {
		t.Fatalf("escaped JSON verify err = %v, got link %q", escErr, gotLink)
	}

	unauthErr := classifyAgyCLIError([]byte(`CLI error: {"error":{"code":401,"message":"Request had invalid authentication credentials.","status":"UNAUTHENTICATED"}}`), nil, io.EOF)
	if codeAssistStatus(unauthErr) != http.StatusUnauthorized {
		t.Fatalf("401 JSON status = %d, want 401 (err=%v)", codeAssistStatus(unauthErr), unauthErr)
	}

	// Finding #9: Verification must reject URLs carrying userinfo credentials.
	if link, _ := Verification([]byte(`{"error":{"details":[{"reason":"VALIDATION_REQUIRED","metadata":{"validation_url":"https://evil@accounts.google.com/signin/continue"}}]}}`)); link != "" {
		t.Fatalf("Verification accepted userinfo URL: %q", link)
	}
}

func TestAntigravityProjectDoesNotSwallowFatalErrors(t *testing.T) {
	verifyURL := "https://accounts.google.com/signin/continue?sarp=1&fatal=1"
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch {
		case r.URL.Path == "/token":
			io.WriteString(w, `{"access_token":"at-1","expires_in":3600}`)
		case strings.HasSuffix(r.URL.Path, ":loadCodeAssist"):
			w.WriteHeader(http.StatusForbidden)
			io.WriteString(w, `{"error":{"code":403,"message":"Verify your account to continue.","status":"PERMISSION_DENIED","details":[{"@type":"type.googleapis.com/google.rpc.ErrorInfo","reason":"VALIDATION_REQUIRED","metadata":{"validation_url":"`+verifyURL+`"}}]}}`)
		case strings.HasSuffix(r.URL.Path, ":fetchAvailableModels"):
			io.WriteString(w, `{"models":{"gemini-3-flash":{"displayName":"Gemini 3 Flash","quotaInfo":{"remainingFraction":0.8}}}}`)
		default:
			http.NotFound(w, r)
		}
	}))
	defer srv.Close()

	googleSandbox(t, &fakeGoogle{})
	oldTok, oldProd, oldDaily := googleTokenURL, codeAssistProd, codeAssistDaily
	googleTokenURL, codeAssistProd, codeAssistDaily = srv.URL+"/token", srv.URL+"/prod", srv.URL+"/daily"
	t.Cleanup(func() { googleTokenURL, codeAssistProd, codeAssistDaily = oldTok, oldProd, oldDaily })

	if err := addGoogleLogin("antigravity", "u@x.com", "Google AI Pro", googleAuth{
		RefreshToken: "rt-1",
		Project:      "kept-proj",
	}); err != nil {
		t.Fatal(err)
	}
	q := googleLoginQuota(context.Background(), Logins("antigravity")[0])
	if q.Error == "" {
		t.Fatal("expected loadCodeAssist VALIDATION_REQUIRED to surface even when Project is cached")
	}
	if link, ok := Verification([]byte(q.Error)); !ok || link != verifyURL {
		t.Fatalf("q.Error = %q, want verification link %q", q.Error, verifyURL)
	}
}

func TestCheckAntigravityAccountsUnifiedAndLegacy(t *testing.T) {
	verifyURL := "https://accounts.google.com/signin/continue?sarp=1&check=1"
	var mu sync.Mutex
	var maxInFlight, curInFlight atomic.Int32
	fetchConfigByTok := map[string]struct {
		code int
		body string
	}{
		"Bearer at-ok": {
			code: 200,
			body: `{"availableExperiences":[{"name":"gemini-3-flash","model":{"modelId":"gemini-3-flash","displayName":"Gemini 3 Flash"}}]}`,
		},
		"Bearer at-verify": {
			code: 403,
			body: `{"error":{"code":403,"message":"Verify your account to continue.","status":"PERMISSION_DENIED","details":[{"@type":"type.googleapis.com/google.rpc.ErrorInfo","reason":"VALIDATION_REQUIRED","metadata":{"validation_url":"` + verifyURL + `"}}]}}`,
		},
		"Bearer at-nomodels": {
			code: 200,
			body: `{"availableExperiences":[{"name":"gemini-3-flash","model":{"modelId":"gemini-3-flash"},"surfaceConfig":{"disabled":true}}]}`,
		},
		"Bearer at-zero": {
			code: 200,
			body: `{"availableExperiences":[{"name":"gemini-3-flash","model":{"modelId":"gemini-3-flash"}}]}`,
		},
	}
	resetFuture := time.Now().Add(2 * time.Hour).UTC().Format(time.RFC3339)

	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		n := curInFlight.Add(1)
		for {
			old := maxInFlight.Load()
			if n <= old || maxInFlight.CompareAndSwap(old, n) {
				break
			}
		}
		time.Sleep(15 * time.Millisecond)
		defer curInFlight.Add(-1)

		auth := r.Header.Get("Authorization")
		switch {
		case r.URL.Path == "/token":
			b, _ := io.ReadAll(r.Body)
			form, _ := url.ParseQuery(string(b))
			switch form.Get("refresh_token") {
			case "1//leg-pro":
				io.WriteString(w, `{"access_token":"at-leg-pro","expires_in":3600}`)
				return
			case "1//leg-tos":
				io.WriteString(w, `{"access_token":"at-leg-tos","expires_in":3600}`)
				return
			}
			w.WriteHeader(400)
			io.WriteString(w, `{"error":"invalid_grant","error_description":"Token has been expired or revoked."}`)
		case strings.HasSuffix(r.URL.Path, "/v1alpha:fetchConfig"):
			mu.Lock()
			resp, ok := fetchConfigByTok[auth]
			mu.Unlock()
			if !ok {
				w.WriteHeader(401)
				return
			}
			w.WriteHeader(resp.code)
			io.WriteString(w, resp.body)
		case strings.HasSuffix(r.URL.Path, "/v1alpha:fetchQuotaStatus"):
			if auth == "Bearer at-zero" {
				io.WriteString(w, `{"buckets":[{"model":{"modelId":"gemini-3-flash"},"resetTime":"`+resetFuture+`"}]}`)
				return
			}
			io.WriteString(w, `{"buckets":[{"remainingFraction":0.8,"resetTime":"`+resetFuture+`","model":{"modelId":"gemini-3-flash"}}]}`)
		case strings.HasSuffix(r.URL.Path, ":loadCodeAssist"):
			if auth == "Bearer at-leg-pro" {
				// Paid Pro account with ineligible free-tier MUST still be HealthOK.
				io.WriteString(w, proLoad)
				return
			}
			if auth == "Bearer at-leg-tos" {
				w.WriteHeader(403)
				io.WriteString(w, `{"error":{"code":403,"message":"This service has been disabled in this account for violation of Terms of Service.","status":"PERMISSION_DENIED"}}`)
				return
			}
			w.WriteHeader(403)
		case strings.HasSuffix(r.URL.Path, ":fetchAvailableModels"):
			io.WriteString(w, withClaude)
		default:
			http.NotFound(w, r)
		}
	}))
	defer srv.Close()

	googleSandbox(t, &fakeGoogle{})
	oldTok, oldProd, oldDaily, oldAicode := googleTokenURL, codeAssistProd, codeAssistDaily, aicodeBase
	oldFind, oldRefresh := findAgyCLI, agyRefreshUnified
	googleTokenURL, codeAssistProd, codeAssistDaily, aicodeBase = srv.URL+"/token", srv.URL+"/prod", srv.URL+"/daily", srv.URL+"/aicode"
	findAgyCLI = func() (agyCLI, bool) { return agyCLI{}, false }
	var uniRefreshes atomic.Int32
	agyRefreshUnified = func(_ context.Context, raw string) (string, error) {
		uniRefreshes.Add(1)
		return raw, nil
	}
	t.Cleanup(func() {
		googleTokenURL, codeAssistProd, codeAssistDaily, aicodeBase = oldTok, oldProd, oldDaily, oldAicode
		findAgyCLI, agyRefreshUnified = oldFind, oldRefresh
	})

	liveExp := time.Now().Add(time.Hour).UnixMilli()
	addUni := func(email, rt, at string) {
		t.Helper()
		a := googleAuth{AccessToken: at, RefreshToken: rt, Expiry: liveExp, Client: agyClientUnified}
		raw, err := agyUnifiedPayload(email, "Google AI Pro", a)
		if err != nil {
			t.Fatal(err)
		}
		if err := addAgyUnifiedLogin(email, "Google AI Pro", a, raw); err != nil {
			t.Fatal(err)
		}
	}

	addUni("ok@x.com", "1//ok", "at-ok")
	addUni("verify@x.com", "1//verify", "at-verify")
	addUni("nomodels@x.com", "1//nomodels", "at-nomodels")
	addUni("zero@x.com", "1//zero", "at-zero")
	addUni("rested@x.com", "1//rested", "at-ok")
	if err := addGoogleLogin("antigravity", "pro@x.com", "Google AI Pro", googleAuth{RefreshToken: "1//leg-pro", Project: "aicode-consumers"}); err != nil {
		t.Fatal(err)
	}
	if err := addGoogleLogin("antigravity", "tos@x.com", "", googleAuth{RefreshToken: "1//leg-tos", Project: "kept-proj"}); err != nil {
		t.Fatal(err)
	}
	if err := addGoogleLogin("antigravity", "revoked@x.com", "", googleAuth{RefreshToken: "1//leg-revoked"}); err != nil {
		t.Fatal(err)
	}

	// Write an active disabled rest in rests.json for rested@x.com.
	restsPath := filepath.Join(filepath.Dir(Path()), "rests.json")
	restData := map[string]any{
		"antigravity@rested@x.com": map[string]any{
			"why":   "restricted",
			"by":    "disabled",
			"until": time.Now().Add(24 * time.Hour).UTC().Format(time.RFC3339),
			"agent": "antigravity",
			"user":  "rested@x.com",
			"said":  "This service has been disabled in this account for violation of Terms of Service.",
		},
	}
	b, _ := json.Marshal(restData)
	if err := os.WriteFile(restsPath, b, 0o600); err != nil {
		t.Fatal(err)
	}

	// 1. Local-only check must make zero network requests and still flag rests.json.
	localRes := CheckAntigravityAccounts(context.Background(), AccountCheckOptions{LocalOnly: true, DelayMin: -1, DelayMax: -1})
	if maxInFlight.Load() != 0 {
		t.Fatalf("LocalOnly hit network (%d)", maxInFlight.Load())
	}
	byUser := map[string]AccountCheck{}
	for _, r := range localRes {
		byUser[r.User] = r
	}
	if byUser["rested@x.com"].Status != HealthSuspended || byUser["rested@x.com"].Source != "rest" {
		t.Fatalf("rested@x.com local = %+v", byUser["rested@x.com"])
	}
	if !byUser["ok@x.com"].OK {
		t.Fatalf("ok@x.com local = %+v", byUser["ok@x.com"])
	}

	// 2. Full serial check across all accounts.
	res := CheckAntigravityAccounts(context.Background(), AccountCheckOptions{DelayMin: -1, DelayMax: -1})
	if maxInFlight.Load() > 1 {
		t.Fatalf("CheckAntigravityAccounts ran %d requests concurrently, want strictly serial (1)", maxInFlight.Load())
	}
	if uniRefreshes.Load() != 0 {
		t.Fatalf("forced %d unified token refreshes on live tokens, want 0", uniRefreshes.Load())
	}
	byUser = map[string]AccountCheck{}
	for _, r := range res {
		byUser[r.User] = r
	}
	wantStatus := map[string]AccountHealth{
		"ok@x.com":       HealthOK,
		"verify@x.com":   HealthVerifyRequired,
		"nomodels@x.com": HealthNoModels,
		"zero@x.com":     HealthQuotaExhausted,
		"rested@x.com":   HealthSuspended,
		"pro@x.com":      HealthOK,
		"tos@x.com":      HealthSuspended,
		"revoked@x.com":  HealthAuthRevoked,
	}
	for u, want := range wantStatus {
		if got := byUser[u].Status; got != want {
			t.Errorf("%s: status = %q, want %q (full: %+v)", u, got, want, byUser[u])
		}
	}
	if byUser["verify@x.com"].VerifyURL != verifyURL {
		t.Errorf("verify@x.com VerifyURL = %q, want %q", byUser["verify@x.com"].VerifyURL, verifyURL)
	}

	// 3. ForAccount targets a secondary account by email or alias.
	if err := SetAccountName("antigravity", "pro@x.com", "Work Pro"); err != nil {
		t.Fatal(err)
	}
	p, ok := googleAccountOf("antigravity")
	if !ok {
		t.Fatal("missing antigravity provider")
	}
	target, err := p.ForAccount("Work Pro")
	if err != nil {
		t.Fatalf("ForAccount(alias): %v", err)
	}
	if target.Account == nil || target.Account.User != "pro@x.com" {
		t.Fatalf("ForAccount returned %+v, want pro@x.com", target.Account)
	}
}

// Regressions for independent review Findings #2, #5, #7, #8:
// - #2: ForAccount + Provider.Test must hit ONLY the target account (never fan out via antigravityPoolModels).
// - #5: Corrupt auth entries in logins.json must surface as HealthLocalError instead of disappearing.
// - #7: Live in-memory gateway verify rests via ActiveRestsVia must surface without hitting network.
// - #8: Legacy account with stale cached access token retries once on 401 and succeeds.
func TestAgyProbeReviewRegressions(t *testing.T) {
	var mu sync.Mutex
	seenTokens := []string{}
	loadCalls := 0
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		auth := r.Header.Get("Authorization")
		switch {
		case r.URL.Path == "/token":
			b, _ := io.ReadAll(r.Body)
			form, _ := url.ParseQuery(string(b))
			switch form.Get("refresh_token") {
			case "1//stale-leg":
				io.WriteString(w, `{"access_token":"at-fresh-leg","expires_in":3600}`)
				return
			}
			w.WriteHeader(400)
			io.WriteString(w, `{"error":"invalid_grant"}`)
		case strings.HasSuffix(r.URL.Path, "/v1alpha:fetchConfig"):
			mu.Lock()
			seenTokens = append(seenTokens, auth)
			mu.Unlock()
			io.WriteString(w, `{"availableExperiences":[{"name":"gemini-3-flash","model":{"modelId":"gemini-3-flash","displayName":"Gemini 3 Flash"}}]}`)
		case strings.HasSuffix(r.URL.Path, ":loadCodeAssist"):
			mu.Lock()
			loadCalls++
			mu.Unlock()
			if auth == "Bearer at-stale-leg" {
				w.WriteHeader(http.StatusUnauthorized)
				io.WriteString(w, `{"error":{"code":401,"message":"Invalid credentials"}}`)
				return
			}
			io.WriteString(w, proLoad)
		case strings.HasSuffix(r.URL.Path, ":fetchAvailableModels"):
			io.WriteString(w, withClaude)
		default:
			http.NotFound(w, r)
		}
	}))
	defer srv.Close()

	googleSandbox(t, &fakeGoogle{})
	oldTok, oldProd, oldDaily, oldAicode := googleTokenURL, codeAssistProd, codeAssistDaily, aicodeBase
	googleTokenURL, codeAssistProd, codeAssistDaily, aicodeBase = srv.URL+"/token", srv.URL+"/prod", srv.URL+"/daily", srv.URL+"/aicode"
	t.Cleanup(func() {
		googleTokenURL, codeAssistProd, codeAssistDaily, aicodeBase = oldTok, oldProd, oldDaily, oldAicode
		ActiveRestsVia(nil)
		ProbeTranslatedVia(nil)
	})

	liveExp := time.Now().Add(time.Hour).UnixMilli()
	addUni := func(email, rt, at string) {
		a := googleAuth{AccessToken: at, RefreshToken: rt, Expiry: liveExp, Client: agyClientUnified}
		raw, err := agyUnifiedPayload(email, "Google AI Pro", a)
		if err != nil {
			t.Fatal(err)
		}
		if err := addAgyUnifiedLogin(email, "Google AI Pro", a, raw); err != nil {
			t.Fatal(err)
		}
	}
	addUni("first@x.com", "1//u1", "at-first")
	addUni("second@x.com", "1//u2", "at-second")
	if err := addGoogleLogin("antigravity", "stale@x.com", "", googleAuth{
		AccessToken:  "at-stale-leg",
		RefreshToken: "1//stale-leg",
		Expiry:       liveExp,
		Project:      "aicode-consumers",
	}); err != nil {
		t.Fatal(err)
	}

	// Finding #2: ForAccount("second@x.com").Test() must NOT hit first@x.com.
	var probedUser string
	ProbeTranslatedVia(func(_ context.Context, p Provider, _ Protocol, _ string) (int, error) {
		probedUser = p.Account.User
		return http.StatusOK, nil
	})
	base, ok := googleAccountOf("antigravity")
	if !ok {
		t.Fatal("missing antigravity provider")
	}
	single, err := base.ForAccount("second@x.com")
	if err != nil {
		t.Fatalf("ForAccount: %v", err)
	}
	rs := single.Test(context.Background())
	if len(rs) != 1 || !rs[0].OK || probedUser != "second@x.com" {
		t.Fatalf("single.Test = %+v (probed=%q)", rs, probedUser)
	}
	mu.Lock()
	gotTokens := append([]string(nil), seenTokens...)
	mu.Unlock()
	for _, tok := range gotTokens {
		if tok != "Bearer at-second" {
			t.Fatalf("ForAccount.Test leaked request to another account: tokens=%v", gotTokens)
		}
	}

	// Finding #5: Append a corrupt auth entry directly to logins.json.
	ls := readLogins()
	ls = append(ls, savedLogin{Agent: "antigravity", User: "corrupt@x.com", Auth: json.RawMessage(`{"refresh_token":""}`)})
	if err := writeLogins(ls); err != nil {
		t.Fatal(err)
	}

	// Finding #7: Live in-memory verify rest via ActiveRestsVia.
	liveVerifyURL := "https://accounts.google.com/signin/continue?sarp=1&live_rest=1"
	ActiveRestsVia(func(agent string) map[string]ActiveRest {
		if agent != "antigravity" {
			return nil
		}
		return map[string]ActiveRest{
			"first@x.com": {
				Why:   "verify",
				By:    "verify",
				Until: time.Now().Add(20 * time.Minute),
				Link:  liveVerifyURL,
				Said:  "Verify your account to continue.",
			},
		}
	})

	// Check corrupt@x.com, first@x.com (live rest), and stale@x.com (Finding #8 retry on 401).
	checks := CheckAntigravityAccounts(context.Background(), AccountCheckOptions{
		Users:    []string{"corrupt@x.com", "first@x.com", "stale@x.com"},
		DelayMin: -1,
		DelayMax: -1,
	})
	byUser := map[string]AccountCheck{}
	for _, c := range checks {
		byUser[c.User] = c
	}
	if byUser["corrupt@x.com"].Status != HealthLocalError {
		t.Fatalf("corrupt@x.com = %+v, want local_error", byUser["corrupt@x.com"])
	}
	if byUser["first@x.com"].Status != HealthVerifyRequired || byUser["first@x.com"].VerifyURL != liveVerifyURL || byUser["first@x.com"].Source != "rest" {
		t.Fatalf("first@x.com = %+v, want live verify rest", byUser["first@x.com"])
	}
	if byUser["stale@x.com"].Status != HealthOK || !byUser["stale@x.com"].OK {
		t.Fatalf("stale@x.com = %+v, want ok after 401 token refresh retry", byUser["stale@x.com"])
	}
	if loadCalls != 2 {
		t.Fatalf("stale@x.com loadCodeAssist calls = %d, want 2 (stale 401 + refreshed 200)", loadCalls)
	}

	// Forced, Google is asked. Passing says nothing of model requests, so
	// the live rest still shows, with how to end it.
	mu.Lock()
	seenTokens = nil
	mu.Unlock()
	checks = CheckAntigravityAccounts(context.Background(), AccountCheckOptions{
		Users:        []string{"first@x.com", "second@x.com"},
		ForceNetwork: true,
		DelayMin:     -1,
		DelayMax:     -1,
	})
	byUser = map[string]AccountCheck{}
	for _, c := range checks {
		byUser[c.User] = c
	}
	mu.Lock()
	asked := slices.Contains(seenTokens, "Bearer at-first")
	mu.Unlock()
	if !asked {
		t.Fatal("a forced check of first@x.com didn't ask Google")
	}
	if c := byUser["first@x.com"]; c.OK || c.Status != HealthVerifyRequired || c.VerifyURL != liveVerifyURL || !strings.Contains(c.Message, "passes now") || !strings.Contains(c.Message, "Routing page") {
		t.Fatalf("first@x.com forced = %+v, want its rest and that Google's check passes", c)
	}
	if c := byUser["second@x.com"]; !c.OK || c.Status != HealthOK {
		t.Fatalf("second@x.com forced = %+v, want ok", c)
	}
}
