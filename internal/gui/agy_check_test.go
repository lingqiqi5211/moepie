package gui

import (
	"bytes"
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/yetone/magpie/internal/provider"
	"github.com/yetone/magpie/internal/testenv"
)

func TestAPILoginCheckEndpoint(t *testing.T) {
	dir := t.TempDir()
	testenv.SetHome(t, dir)
	t.Setenv("XDG_CONFIG_HOME", filepath.Join(dir, "config"))
	t.Setenv("XDG_CACHE_HOME", filepath.Join(dir, "cache"))

	cfgDir := filepath.Dir(provider.Path())
	if err := os.MkdirAll(cfgDir, 0o700); err != nil {
		t.Fatal(err)
	}
	logins := []map[string]any{
		{
			"agent": "antigravity",
			"user":  "healthy@x.com",
			"auth":  map[string]any{"refresh_token": "1//rt1", "client": "unified"},
		},
		{
			"agent":   "antigravity",
			"user":    "revoked@x.com",
			"auth":    map[string]any{"refresh_token": "1//rt2"},
			"refused": "revoked:invalid_grant",
		},
	}
	lb, _ := json.Marshal(logins)
	if err := os.WriteFile(filepath.Join(cfgDir, "logins.json"), lb, 0o600); err != nil {
		t.Fatal(err)
	}
	rests := map[string]any{
		"antigravity@healthy@x.com": map[string]any{
			"why":   "verify",
			"by":    "verify",
			"until": time.Now().Add(time.Hour).UTC().Format(time.RFC3339),
			"link":  "https://accounts.google.com/signin/continue?sarp=1&from=rest",
			"agent": "antigravity",
			"user":  "healthy@x.com",
			"said":  "Verify your account to continue.",
		},
	}
	rb, _ := json.Marshal(rests)
	if err := os.WriteFile(filepath.Join(cfgDir, "rests.json"), rb, 0o600); err != nil {
		t.Fatal(err)
	}

	h := Handler(nil, nil)

	// Unsupported agent returns 400.
	rec := httptest.NewRecorder()
	h.ServeHTTP(rec, httptest.NewRequest("POST", "/api/login/check", bytes.NewBufferString(`{"agent":"codex","localOnly":true}`)))
	if rec.Code != http.StatusBadRequest {
		t.Fatalf("unsupported agent status = %d, want 400", rec.Code)
	}

	// Local-only check returns structured verdicts including verifyURL.
	rec = httptest.NewRecorder()
	h.ServeHTTP(rec, httptest.NewRequest("POST", "/api/login/check", bytes.NewBufferString(`{"agent":"antigravity","localOnly":true}`)))
	if rec.Code != http.StatusOK {
		t.Fatalf("POST /api/login/check: %d %s", rec.Code, rec.Body)
	}
	var out struct {
		Results []provider.AccountCheck `json:"results"`
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &out); err != nil {
		t.Fatal(err)
	}
	if len(out.Results) != 2 {
		t.Fatalf("got %d results, want 2: %+v", len(out.Results), out.Results)
	}
	byUser := map[string]provider.AccountCheck{}
	for _, r := range out.Results {
		byUser[r.User] = r
	}
	if byUser["healthy@x.com"].Status != provider.HealthVerifyRequired ||
		byUser["healthy@x.com"].VerifyURL != "https://accounts.google.com/signin/continue?sarp=1&from=rest" {
		t.Fatalf("healthy@x.com = %+v", byUser["healthy@x.com"])
	}
	if byUser["revoked@x.com"].Status != provider.HealthAuthRevoked {
		t.Fatalf("revoked@x.com = %+v", byUser["revoked@x.com"])
	}

	// Empty match must serialize as [] rather than null.
	rec = httptest.NewRecorder()
	h.ServeHTTP(rec, httptest.NewRequest("POST", "/api/login/check", bytes.NewBufferString(`{"agent":"antigravity","user":"nobody@x.com","localOnly":true}`)))
	if rec.Code != http.StatusOK || !strings.Contains(rec.Body.String(), `"results":[]`) {
		t.Fatalf("empty check response = %d %s, want empty JSON array", rec.Code, rec.Body.String())
	}
}

func TestAPIProviderTestSingleAccount(t *testing.T) {
	dir := t.TempDir()
	testenv.SetHome(t, dir)
	t.Setenv("XDG_CONFIG_HOME", filepath.Join(dir, "config"))
	t.Setenv("XDG_CACHE_HOME", filepath.Join(dir, "cache"))

	cfgDir := filepath.Dir(provider.Path())
	if err := os.MkdirAll(cfgDir, 0o700); err != nil {
		t.Fatal(err)
	}
	logins := []map[string]any{
		{
			"agent":  "antigravity",
			"user":   "first@x.com",
			"active": true,
			"on":     true,
			"auth":   map[string]any{"refresh_token": "1//rt1", "client": "unified"},
		},
		{
			"agent": "antigravity",
			"user":  "second@x.com",
			"on":    true,
			"auth":  map[string]any{"refresh_token": "1//rt2", "client": "unified"},
		},
	}
	lb, _ := json.Marshal(logins)
	if err := os.WriteFile(filepath.Join(cfgDir, "logins.json"), lb, 0o600); err != nil {
		t.Fatal(err)
	}

	var probedUsers []string
	provider.ProbeTranslatedVia(func(_ context.Context, p provider.Provider, _ provider.Protocol, _ string) (int, error) {
		if p.Account != nil {
			probedUsers = append(probedUsers, p.Account.User)
		}
		return http.StatusOK, nil
	})
	t.Cleanup(func() { provider.ProbeTranslatedVia(nil) })

	h := Handler(nil, nil)
	rec := httptest.NewRecorder()
	h.ServeHTTP(rec, httptest.NewRequest("POST", "/api/provider/test", bytes.NewBufferString(`{"id":"antigravity","user":"second@x.com"}`)))
	if rec.Code != http.StatusOK {
		t.Fatalf("POST /api/provider/test: %d %s", rec.Code, rec.Body.String())
	}
	var out struct {
		Results []provider.Result `json:"results"`
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &out); err != nil {
		t.Fatal(err)
	}
	if len(probedUsers) != 1 || probedUsers[0] != "second@x.com" {
		t.Fatalf("probed users = %v, want [second@x.com]", probedUsers)
	}
	if len(out.Results) != 1 || !out.Results[0].OK || out.Results[0].Account != "second@x.com" {
		t.Fatalf("results = %+v", out.Results)
	}
}
