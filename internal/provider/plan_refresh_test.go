package provider

import (
	"context"
	"encoding/base64"
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"testing"
	"time"
)

func testPlanJWT(t *testing.T, email, plan string) string {
	t.Helper()
	hdr := base64.RawURLEncoding.EncodeToString([]byte(`{"alg":"none","typ":"JWT"}`))
	claims := map[string]any{
		"exp": float64(time.Now().Add(time.Hour).Unix()),
		"https://api.openai.com/auth": map[string]any{
			"chatgpt_plan_type": plan,
		},
	}
	if email != "" {
		claims["email"] = email
	}
	b, err := json.Marshal(claims)
	if err != nil {
		t.Fatal(err)
	}
	return hdr + "." + base64.RawURLEncoding.EncodeToString(b) + ".sig"
}

func TestGooglePlanRefreshUpdatesLoginsAndDowngrades(t *testing.T) {
	f := &fakeGoogle{
		load:   `{"cloudaicompanionProject":"proj-1","currentTier":{"id":"standard-tier","name":"Standard"},"paidTier":{"id":"g1-pro-tier","name":"Google AI Pro"}}`,
		models: `{"models":{"gemini-2.5-pro":{"displayName":"Gemini 2.5 Pro","quotaInfo":{"remainingFraction":0.8}}}}`,
	}
	googleSandbox(t, f)
	if err := addGoogleLogin("antigravity", "alice@example.com", "Google AI Pro", googleAuth{
		RefreshToken: "rt-1",
		Project:      "proj-1",
	}); err != nil {
		t.Fatal(err)
	}

	ctx := context.Background()
	ls := Logins("antigravity")
	if len(ls) != 1 || ls[0].Plan != "Google AI Pro" {
		t.Fatalf("initial logins = %+v", ls)
	}

	q := googleLoginQuota(ctx, ls[0])
	if q.Error != "" || q.Plan != "Google AI Pro" {
		t.Fatalf("first quota = %+v", q)
	}

	// Upgrade on Google's side: cached within TTL until refresh invalidates it.
	f.mu.Lock()
	f.load = `{"cloudaicompanionProject":"proj-1","currentTier":{"id":"standard-tier","name":"Standard"},"paidTier":{"id":"g1-ultra-tier","name":"Google AI Ultra"}}`
	f.mu.Unlock()

	forgetLoginReading(ls[0])
	q = googleLoginQuota(ctx, ls[0])
	if q.Error != "" || q.Plan != "Google AI Ultra" {
		t.Fatalf("upgraded quota = %+v, want Google AI Ultra", q)
	}
	if got := Logins("antigravity")[0].Plan; got != "Google AI Ultra" {
		t.Fatalf("persisted upgraded plan = %q, want Google AI Ultra", got)
	}

	// Transient loadCodeAssist failure with a kept project must neither erase
	// the saved plan nor poison googleState.projects.
	f.mu.Lock()
	f.load = `{invalid`
	f.mu.Unlock()
	AskUsage()
	q = googleLoginQuota(ctx, Logins("antigravity")[0])
	if q.Error != "" || q.Plan != "Google AI Ultra" {
		t.Fatalf("quota on transient loadCodeAssist error = %+v, want Google AI Ultra kept", q)
	}
	if got := Logins("antigravity")[0].Plan; got != "Google AI Ultra" {
		t.Fatalf("saved plan erased on transient loadCodeAssist error: %q", got)
	}

	// Downgrade to free without an extra refresh (since the failed fallback was not cached).
	f.mu.Lock()
	f.load = `{"cloudaicompanionProject":"proj-1","currentTier":{"id":"free-tier","name":""}}`
	f.mu.Unlock()
	q = googleLoginQuota(ctx, Logins("antigravity")[0])
	if q.Error != "" || q.Plan != "free-tier" {
		t.Fatalf("downgraded quota = %+v, want free-tier", q)
	}
	if got := Logins("antigravity")[0].Plan; got != "free-tier" {
		t.Fatalf("persisted downgraded plan = %q, want free-tier", got)
	}
}

func TestCodexPlanRefreshPersistsAndSurvivesRememberLogins(t *testing.T) {
	home := t.TempDir()
	t.Setenv("HOME", home)
	t.Setenv("USERPROFILE", home)
	t.Setenv("XDG_CONFIG_HOME", filepath.Join(home, ".config"))
	t.Setenv("XDG_CACHE_HOME", filepath.Join(home, ".cache"))
	dir := filepath.Join(home, ".codex")
	t.Setenv("CODEX_HOME", dir)
	if err := os.MkdirAll(dir, 0o700); err != nil {
		t.Fatal(err)
	}

	idTok := testPlanJWT(t, "codex@example.com", "plus")
	accTok := testPlanJWT(t, "codex@example.com", "plus")
	authJSON := `{"auth_mode":"chatgpt","tokens":{"access_token":"` + accTok + `","id_token":"` + idTok + `","refresh_token":"rt-codex","account_id":"acct-1"}}`
	if err := os.WriteFile(filepath.Join(dir, "auth.json"), []byte(authJSON), 0o600); err != nil {
		t.Fatal(err)
	}

	rememberLogins(true)
	if got := Logins("codex"); len(got) != 1 || got[0].Plan != "plus" {
		t.Fatalf("initial codex logins = %+v", got)
	}

	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path == "/wham/usage" {
			io.WriteString(w, `{"plan_type":"pro","rate_limit":{"primary_window":{"used_percent":12,"limit_window_seconds":18000}}}`)
			return
		}
		http.NotFound(w, r)
	}))
	t.Cleanup(srv.Close)
	oldBase := CodexBase
	CodexBase = srv.URL + "/codex"
	t.Cleanup(func() { CodexBase = oldBase })

	q := codexSubscriptionUsage(context.Background(), dir)
	if q.Error != "" || q.Plan != "pro" {
		t.Fatalf("codexSubscriptionUsage = %+v, want pro", q)
	}
	if got := Logins("codex")[0].Plan; got != "pro" {
		t.Fatalf("persisted codex plan = %q, want pro", got)
	}

	// Re-scanning the unchanged auth.json must not clobber the fresher /wham/usage plan.
	rememberLogins(true)
	if got := Logins("codex")[0].Plan; got != "pro" {
		t.Fatalf("codex plan after rememberLogins = %q, want pro", got)
	}
	if p, ok := codexAccount(home); !ok || p.Account == nil || p.Account.Plan != "pro" {
		t.Fatalf("codexAccount plan = %+v (ok=%v), want pro", p.Account, ok)
	}

	// Access token takes precedence over a stale ID token when refreshing omits id_token.
	var a codexAuth
	a.Tokens.IDToken = testPlanJWT(t, "codex@example.com", "plus")
	a.Tokens.AccessToken = testPlanJWT(t, "codex@example.com", "pro")
	if got := codexAuthPlan(a); got != "pro" {
		t.Fatalf("codexAuthPlan = %q, want pro", got)
	}
}

func TestClaudeTakeDirUpdatesPlanWithoutTokenRotation(t *testing.T) {
	oldCred := claudeCredentials{}
	oldCred.OAuth.AccessToken = "at-1"
	oldCred.OAuth.RefreshToken = "rt-1"
	oldCred.OAuth.SubscriptionType = "pro"
	raw, err := oldCred.marshal()
	if err != nil {
		t.Fatal(err)
	}

	l := savedLogin{Agent: "claude", User: "claude@example.com", Plan: "pro", Auth: raw, Lapsed: "kept-mark"}
	updated := oldCred
	updated.OAuth.SubscriptionType = "max"

	changed, err := takeClaudeDir(&l, updated)
	if err != nil || !changed {
		t.Fatalf("takeClaudeDir upgrade = (%v, %v), want (true, nil)", changed, err)
	}
	if l.Plan != "max" {
		t.Fatalf("l.Plan = %q, want max", l.Plan)
	}
	if l.Lapsed != "kept-mark" {
		t.Fatalf("l.Lapsed = %q, want kept-mark preserved without token rotation", l.Lapsed)
	}

	changed, err = takeClaudeDir(&l, updated)
	if err != nil || changed {
		t.Fatalf("second unchanged takeClaudeDir = (%v, %v), want (false, nil)", changed, err)
	}
}

func TestSiwcPlanPrefersAccessTokenOverStaleIDToken(t *testing.T) {
	freshAccess := testPlanJWT(t, "siwc@example.com", "pro")
	staleID := testPlanJWT(t, "siwc@example.com", "plus")
	if got := siwcPlan(siwcCreds{Access: freshAccess, IDToken: staleID}); got != "pro" {
		t.Fatalf("siwcPlan(freshAccess, staleID) = %q, want pro", got)
	}
	if got := siwcPlan(siwcCreds{Access: "opaque-token", IDToken: staleID}); got != "plus" {
		t.Fatalf("siwcPlan(opaque, staleID) = %q, want plus", got)
	}
}
