package provider

import (
	"context"
	"encoding/base64"
	"encoding/json"
	"errors"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"github.com/yetone/magpie/internal/proc"
)

type agyFakeKeyring struct {
	mu      sync.Mutex
	value   string
	readErr error
	keeps   func(string) string
	writes  []string
}

func (k *agyFakeKeyring) Where() string { return "the test's keyring" }

func (k *agyFakeKeyring) Read() (string, error) {
	k.mu.Lock()
	defer k.mu.Unlock()
	if k.readErr != nil {
		return "", k.readErr
	}
	if k.value == "" {
		return "", errAgyNoEntry
	}
	return k.value, nil
}

func (k *agyFakeKeyring) Write(v string) error {
	k.mu.Lock()
	defer k.mu.Unlock()
	k.writes = append(k.writes, v)
	if k.keeps != nil {
		v = k.keeps(v)
	}
	k.value = v
	return nil
}

func (k *agyFakeKeyring) setRaw(v string) {
	k.mu.Lock()
	k.value = v
	k.mu.Unlock()
}

func (k *agyFakeKeyring) getRaw() string {
	k.mu.Lock()
	defer k.mu.Unlock()
	return k.value
}

func (k *agyFakeKeyring) writeCount() int {
	k.mu.Lock()
	defer k.mu.Unlock()
	return len(k.writes)
}

func agyValue(email, refresh, access string, expiry time.Time) string {
	b, _ := json.Marshal(map[string]any{
		"token": map[string]any{
			"access_token":  access,
			"refresh_token": refresh,
			"expiry":        expiry.UTC().Format(time.RFC3339Nano),
			"expires_in":    3599,
			"token_type":    "Bearer",
		},
		"auth_method":    "consumer",
		"id_token_email": email,
	})
	return string(b)
}

type agyWorldT struct {
	home     string
	kr       *agyFakeKeyring
	google   *atomic.Int32
	refuse   atomic.Bool
	googleUp atomic.Bool
}

func agyWorld(t *testing.T) *agyWorldT {
	t.Helper()
	home := signIn(t)
	for _, k := range agyEnvSignIns {
		t.Setenv(k, "")
	}
	w := &agyWorldT{
		home:   home,
		kr:     &agyFakeKeyring{value: agyValue("a@x.com", "ra", "acc-a", time.Now().Add(time.Hour))},
		google: &atomic.Int32{},
	}
	w.googleUp.Store(true)
	googleState.Lock()
	delete(googleState.tokens, "ra")
	delete(googleState.tokens, "rb")
	delete(googleState.tokens, "rc")
	googleState.Unlock()

	oldKR, oldFam, oldEnv, oldEvery := agyKeyringHere, agyFamily, agyEnvOf, agyGuardEvery
	agyKeyringHere = func() (agyKeyring, error) { return w.kr, nil }
	agyFamily = func(context.Context) ([]proc.Kin, error) { return nil, nil }
	agyEnvOf = func(context.Context, int, ...string) (map[string]string, error) { return nil, proc.ErrNoEnv }
	agyGuardEvery = 15 * time.Millisecond
	t.Cleanup(func() {
		stopAgyGuard()
		agyKeyringHere, agyFamily, agyEnvOf, agyGuardEvery = oldKR, oldFam, oldEnv, oldEvery
	})

	srv := httptest.NewServer(http.HandlerFunc(func(rw http.ResponseWriter, r *http.Request) {
		w.google.Add(1)
		_ = r.ParseForm()
		if !w.googleUp.Load() {
			rw.WriteHeader(http.StatusBadGateway)
			return
		}
		rt := r.Form.Get("refresh_token")
		if w.refuse.Load() || r.Form.Get("client_id") != antigravityApp.clientID || (rt != "rb" && rt != "rc") {
			rw.WriteHeader(http.StatusBadRequest)
			_, _ = rw.Write([]byte(`{"error":"invalid_grant","error_description":"Token has been expired or revoked."}`))
			return
		}
		_, _ = rw.Write([]byte(`{"access_token":"fresh-` + rt + `","expires_in":3599,"token_type":"Bearer"}`))
	}))
	t.Cleanup(srv.Close)
	oldURL := googleTokenURL
	googleTokenURL = srv.URL
	t.Cleanup(func() { googleTokenURL = oldURL })

	authA, _ := json.Marshal(googleAuth{AccessToken: "acc-a", RefreshToken: "ra", Expiry: time.Now().Add(time.Hour).UnixMilli()})
	authB, _ := json.Marshal(googleAuth{AccessToken: "old-b", RefreshToken: "rb", Expiry: time.Now().Add(30 * time.Minute).UnixMilli()})
	if err := writeLogins([]savedLogin{
		{Agent: "antigravity", User: "a@x.com", Auth: authA, First: true, On: true},
		{Agent: "antigravity", User: "b@x.com", Auth: authB, On: true},
	}); err != nil {
		t.Fatal(err)
	}
	return w
}

func waitForCondition(t *testing.T, timeout time.Duration, cond func() bool, desc string) {
	t.Helper()
	deadline := time.Now().Add(timeout)
	for time.Now().Before(deadline) {
		if cond() {
			return
		}
		time.Sleep(10 * time.Millisecond)
	}
	t.Fatalf("timed out waiting for %s", desc)
}

func TestAntigravitySwitchWritesAgyKeyringInSwitchMode(t *testing.T) {
	w := agyWorld(t)
	if err := SetSwitchOnly("antigravity", true); err != nil {
		t.Fatal(err)
	}
	if err := SwitchLogin("antigravity", "b@x.com"); err != nil {
		t.Fatalf("SwitchLogin: %v", err)
	}
	if w.google.Load() != 1 {
		t.Fatalf("expected 1 Google renew call, got %d", w.google.Load())
	}
	got, err := agyParse(w.kr.getRaw())
	if err != nil {
		t.Fatalf("keyring value unreadable: %v", err)
	}
	if got.Email != "b@x.com" || got.refreshToken() != "rb" || got.accessToken() != "fresh-rb" {
		t.Fatalf("keyring got email=%q rt=%q acc=%q", got.Email, got.refreshToken(), got.accessToken())
	}
	if agyGuardActive() {
		t.Fatal("guard should not stay active when no older agy process was running")
	}
	// backup kept the old keyring entry
	bak, err := os.ReadFile(agyBackupPath())
	if err != nil {
		t.Fatalf("backup missing: %v", err)
	}
	old, err := agyParse(string(bak))
	if err != nil || old.Email != "a@x.com" || old.refreshToken() != "ra" {
		t.Fatalf("backup = %q (%v)", string(bak), err)
	}
	// logins.json updated
	ls := Logins("antigravity")
	if len(ls) == 0 || !ls[0].Active || ls[0].User != "b@x.com" {
		t.Fatalf("first login = %+v", ls)
	}
	if AgySwitchedAt().IsZero() {
		t.Fatal("AgySwitchedAt not recorded")
	}
}

func TestAntigravityPerAccountSwitchModeAndProxyMode(t *testing.T) {
	w := agyWorld(t)
	// Channel defaults to proxy: switching a proxy account only reorders logins.json.
	if err := SwitchLogin("antigravity", "b@x.com"); err != nil {
		t.Fatalf("proxy SwitchLogin: %v", err)
	}
	if w.kr.writeCount() != 0 {
		t.Fatalf("proxy-mode SwitchLogin unexpectedly wrote keyring: %d writes", w.kr.writeCount())
	}
	// Per-account switch override writes keyring even while channel default is proxy.
	if err := SwitchLogin("antigravity", "a@x.com"); err != nil {
		t.Fatal(err)
	}
	if err := SetAccountMode("antigravity", "b@x.com", AccountModeSwitch); err != nil {
		t.Fatal(err)
	}
	if err := SwitchLogin("antigravity", "b@x.com"); err != nil {
		t.Fatalf("per-account switch SwitchLogin: %v", err)
	}
	if w.kr.writeCount() != 1 {
		t.Fatalf("expected 1 keyring write, got %d", w.kr.writeCount())
	}
	got, _ := agyParse(w.kr.getRaw())
	if got.Email != "b@x.com" || got.refreshToken() != "rb" {
		t.Fatalf("keyring = %+v", got)
	}
}

func TestSwitchAgyLoginWritesKeyringEvenInProxyMode(t *testing.T) {
	w := agyWorld(t)
	if err := SwitchAgyLogin("b@x.com"); err != nil {
		t.Fatalf("SwitchAgyLogin: %v", err)
	}
	got, _ := agyParse(w.kr.getRaw())
	if got.Email != "b@x.com" || got.refreshToken() != "rb" {
		t.Fatalf("keyring = %+v", got)
	}
}

func TestAntigravityLiveSwitchAndAntiOverwriteGuard(t *testing.T) {
	t.Run("switches while running and restores when old process overwrites keyring", func(t *testing.T) {
		w := agyWorld(t)
		var procsMu sync.Mutex
		procs := []proc.Kin{
			{PID: 20, PPID: 1, Args: `C:\Users\me\AppData\Local\agy\bin\agy.exe acp`},
		}
		agyFamily = func(context.Context) ([]proc.Kin, error) {
			procsMu.Lock()
			defer procsMu.Unlock()
			out := make([]proc.Kin, len(procs))
			copy(out, procs)
			return out, nil
		}

		if err := SwitchAgyLogin("b@x.com"); err != nil {
			t.Fatalf("live switch while agy running should succeed: %v", err)
		}
		if !agyGuardActive() {
			t.Fatal("expected anti-overwrite guard to be active while old agy pid 20 runs")
		}
		// Simulate old process renewing its old token and writing a@x.com back into keyring.
		w.kr.setRaw(agyValue("a@x.com", "ra", "renewed-a", time.Now().Add(time.Hour)))
		waitForCondition(t, 2*time.Second, func() bool {
			got, err := agyParse(w.kr.getRaw())
			return err == nil && got.Email == "b@x.com" && got.refreshToken() == "rb"
		}, "guard to restore b@x.com after old process wrote back a@x.com")

		// Once old process exits, guard stops automatically.
		procsMu.Lock()
		procs = nil
		procsMu.Unlock()
		waitForCondition(t, 2*time.Second, func() bool {
			return !agyGuardActive()
		}, "guard to stop after old agy process exited")
	})

	t.Run("chained switches guard all replaced accounts", func(t *testing.T) {
		w := agyWorld(t)
		authA, _ := json.Marshal(googleAuth{AccessToken: "acc-a", RefreshToken: "ra", Expiry: time.Now().Add(time.Hour).UnixMilli()})
		authB, _ := json.Marshal(googleAuth{AccessToken: "old-b", RefreshToken: "rb", Expiry: time.Now().Add(time.Hour).UnixMilli()})
		authC, _ := json.Marshal(googleAuth{AccessToken: "old-c", RefreshToken: "rc", Expiry: time.Now().Add(time.Hour).UnixMilli()})
		if err := writeLogins([]savedLogin{
			{Agent: "antigravity", User: "a@x.com", Auth: authA, First: true, On: true},
			{Agent: "antigravity", User: "b@x.com", Auth: authB, On: true},
			{Agent: "antigravity", User: "c@x.com", Auth: authC, On: true},
		}); err != nil {
			t.Fatal(err)
		}
		agyFamily = func(context.Context) ([]proc.Kin, error) {
			return []proc.Kin{
				{PID: 20, PPID: 1, Args: `C:\Users\me\AppData\Local\agy\bin\agy.exe acp`},
				{PID: 30, PPID: 1, Args: `C:\Users\me\AppData\Local\agy\bin\agy.exe chat`},
			}, nil
		}
		if err := SwitchAgyLogin("b@x.com"); err != nil {
			t.Fatal(err)
		}
		if err := SwitchAgyLogin("c@x.com"); err != nil {
			t.Fatal(err)
		}
		// Overwrite from first account a@x.com -> restored to c@x.com
		w.kr.setRaw(agyValue("a@x.com", "ra", "renewed-a", time.Now().Add(time.Hour)))
		waitForCondition(t, 2*time.Second, func() bool {
			got, err := agyParse(w.kr.getRaw())
			return err == nil && got.Email == "c@x.com" && got.refreshToken() == "rc"
		}, "guard to restore c@x.com after a@x.com write-back")

		// Overwrite from second account b@x.com -> restored to c@x.com
		w.kr.setRaw(agyValue("b@x.com", "rb", "renewed-b", time.Now().Add(time.Hour)))
		waitForCondition(t, 2*time.Second, func() bool {
			got, err := agyParse(w.kr.getRaw())
			return err == nil && got.Email == "c@x.com" && got.refreshToken() == "rc"
		}, "guard to restore c@x.com after b@x.com write-back")
	})

	t.Run("manual third-party sign-in stops guard without overwriting", func(t *testing.T) {
		w := agyWorld(t)
		agyFamily = func(context.Context) ([]proc.Kin, error) {
			return []proc.Kin{{PID: 20, PPID: 1, Args: `C:\Users\me\AppData\Local\agy\bin\agy.exe acp`}}, nil
		}
		if err := SwitchAgyLogin("b@x.com"); err != nil {
			t.Fatal(err)
		}
		// User manually runs `agy login` to a brand new account d@x.com ("rd").
		manual := agyValue("d@x.com", "rd", "acc-d", time.Now().Add(time.Hour))
		w.kr.setRaw(manual)
		waitForCondition(t, 2*time.Second, func() bool {
			return !agyGuardActive()
		}, "guard to stop when user signs in to a new account manually")
		got, err := agyParse(w.kr.getRaw())
		if err != nil || got.Email != "d@x.com" || got.refreshToken() != "rd" {
			t.Fatalf("guard unexpectedly overwrote manual sign-in: %+v (%v)", got, err)
		}
	})
}

func TestAntigravitySwitchSafetyRefusals(t *testing.T) {
	t.Run("revoked token refuses", func(t *testing.T) {
		w := agyWorld(t)
		w.refuse.Store(true)
		err := SwitchAgyLogin("b@x.com")
		if err == nil || !strings.Contains(err.Error(), "Google no longer takes") {
			t.Fatalf("err = %v", err)
		}
		if w.kr.writeCount() != 0 {
			t.Fatal("keyring written with revoked token")
		}
	})

	t.Run("google down keeps fresh token or refuses expired", func(t *testing.T) {
		w := agyWorld(t)
		w.googleUp.Store(false)
		// b@x.com has 30m left -> succeeds using existing token
		if err := SwitchAgyLogin("b@x.com"); err != nil {
			t.Fatalf("google down with 30m token left: %v", err)
		}
		got, _ := agyParse(w.kr.getRaw())
		if got.accessToken() != "old-b" {
			t.Fatalf("access = %q", got.accessToken())
		}
		// expired token refuses when Google is down
		googleState.Lock()
		delete(googleState.tokens, "rb")
		googleState.Unlock()
		w.kr.setRaw(agyValue("a@x.com", "ra", "acc-a", time.Now().Add(time.Hour)))
		authB, _ := json.Marshal(googleAuth{AccessToken: "old-b", RefreshToken: "rb", Expiry: time.Now().Add(2 * time.Minute).UnixMilli()})
		authA, _ := json.Marshal(googleAuth{AccessToken: "acc-a", RefreshToken: "ra", Expiry: time.Now().Add(time.Hour).UnixMilli()})
		_ = writeLogins([]savedLogin{
			{Agent: "antigravity", User: "a@x.com", Auth: authA, First: true, On: true},
			{Agent: "antigravity", User: "b@x.com", Auth: authB, On: true},
		})
		if err := SwitchAgyLogin("b@x.com"); err == nil || !strings.Contains(err.Error(), "has run out") {
			t.Fatalf("expected run-out error, got %v", err)
		}
	})

	t.Run("verification mismatch rolls back", func(t *testing.T) {
		w := agyWorld(t)
		before := w.kr.getRaw()
		w.kr.keeps = func(v string) string {
			if strings.Contains(v, "fresh-rb") {
				return agyValue("wrong@x.com", "r-wrong", "acc-w", time.Now().Add(time.Hour))
			}
			return v
		}
		err := SwitchAgyLogin("b@x.com")
		if err == nil || !strings.Contains(err.Error(), "didn't keep") {
			t.Fatalf("err = %v", err)
		}
		if w.kr.getRaw() != before {
			t.Fatalf("keyring not rolled back: %q", w.kr.getRaw())
		}
	})

	t.Run("already signed in skips rewrite", func(t *testing.T) {
		w := agyWorld(t)
		if err := SwitchAgyLogin("a@x.com"); err != nil {
			t.Fatalf("already-on-account switch failed: %v", err)
		}
		if w.kr.writeCount() != 0 {
			t.Fatalf("expected 0 writes, got %d", w.kr.writeCount())
		}
	})

	t.Run("env sign-in refuses", func(t *testing.T) {
		_ = agyWorld(t)
		agyKeyringHere = agySystemKeyring
		t.Setenv("GEMINI_API_KEY", "AIza-test")
		if err := SwitchAgyLogin("b@x.com"); err == nil || !strings.Contains(err.Error(), "GEMINI_API_KEY") {
			t.Fatalf("err = %v", err)
		}
	})
}

func TestAntigravityAutoSwitchWhenSpent(t *testing.T) {
	t.Run("switches switch-only account when a pool hits 98% and skips proxy accounts", func(t *testing.T) {
		w := agyWorld(t)
		authA, _ := json.Marshal(googleAuth{AccessToken: "acc-a", RefreshToken: "ra", Expiry: time.Now().Add(time.Hour).UnixMilli()})
		authB, _ := json.Marshal(googleAuth{AccessToken: "old-b", RefreshToken: "rb", Expiry: time.Now().Add(time.Hour).UnixMilli()})
		authC, _ := json.Marshal(googleAuth{AccessToken: "old-c", RefreshToken: "rc", Expiry: time.Now().Add(time.Hour).UnixMilli()})
		if err := writeLogins([]savedLogin{
			{Agent: "antigravity", User: "a@x.com", Auth: authA, First: true, On: true},
			{Agent: "antigravity", User: "b@x.com", Auth: authB, On: true},
			{Agent: "antigravity", User: "c@x.com", Auth: authC, On: true},
		}); err != nil {
			t.Fatal(err)
		}
		// Channel is SwitchOnly; b@x.com is explicitly overridden to proxy -> must be skipped!
		if err := SetSwitchOnly("antigravity", true); err != nil {
			t.Fatal(err)
		}
		if err := SetAccountMode("antigravity", "b@x.com", AccountModeProxy); err != nil {
			t.Fatal(err)
		}

		resets := time.Now().Add(4 * time.Hour)
		var reads int
		LoginUsageVia(func(_ context.Context, agent string) map[string]SubscriptionQuota {
			if agent != "antigravity" {
				return nil
			}
			reads++
			return map[string]SubscriptionQuota{
				"a@x.com": {Provider: "antigravity", User: "a@x.com", Windows: []QuotaWindow{
					{Name: "5 hours", Pool: "Gemini Models", Used: 20, ResetsAt: &resets},
					{Name: "5 hours", Pool: "Claude and GPT models", Used: 99, ResetsAt: &resets},
				}},
				"b@x.com": {Provider: "antigravity", User: "b@x.com", Windows: []QuotaWindow{
					{Name: "5 hours", Pool: "Gemini Models", Used: 0, ResetsAt: &resets},
					{Name: "5 hours", Pool: "Claude and GPT models", Used: 0, ResetsAt: &resets},
				}},
				"c@x.com": {Provider: "antigravity", User: "c@x.com", Windows: []QuotaWindow{
					{Name: "5 hours", Pool: "Gemini Models", Used: 10, ResetsAt: &resets},
					{Name: "5 hours", Pool: "Claude and GPT models", Used: 15, ResetsAt: &resets},
				}},
			}
		})
		t.Cleanup(func() { LoginUsageVia(nil) })

		to, err := SwitchAntigravityWhenSpent(context.Background())
		if err != nil {
			t.Fatalf("SwitchAntigravityWhenSpent: %v", err)
		}
		if to != "c@x.com" {
			t.Fatalf("switched to %q, want c@x.com (skipping proxy account b@x.com)", to)
		}
		got, _ := agyParse(w.kr.getRaw())
		if got.Email != "c@x.com" || got.refreshToken() != "rc" {
			t.Fatalf("keyring = %+v", got)
		}
	})

	t.Run("stays put when active switch account still has room", func(t *testing.T) {
		w := agyWorld(t)
		if err := SetSwitchOnly("antigravity", true); err != nil {
			t.Fatal(err)
		}
		resets := time.Now().Add(4 * time.Hour)
		var reads int
		LoginUsageVia(func(_ context.Context, agent string) map[string]SubscriptionQuota {
			if agent != "antigravity" {
				return nil
			}
			reads++
			return map[string]SubscriptionQuota{
				"a@x.com": {Provider: "antigravity", User: "a@x.com", Windows: []QuotaWindow{
					{Name: "5 hours", Pool: "Gemini Models", Used: 40, ResetsAt: &resets},
				}},
			}
		})
		t.Cleanup(func() { LoginUsageVia(nil) })

		to, err := SwitchAntigravityWhenSpent(context.Background())
		if err != nil || to != "" || w.kr.writeCount() != 0 {
			t.Fatalf("expected stay: to=%q err=%v writes=%d", to, err, w.kr.writeCount())
		}
		if reads != 1 {
			t.Fatalf("expected only 1 usage read (active account alone), got %d", reads)
		}
	})

	t.Run("does nothing when all accounts are proxy mode", func(t *testing.T) {
		w := agyWorld(t)
		LoginUsageVia(func(_ context.Context, _ string) map[string]SubscriptionQuota {
			t.Fatal("usage should not be polled when no switch-mode accounts exist")
			return nil
		})
		t.Cleanup(func() { LoginUsageVia(nil) })

		to, err := SwitchAntigravityWhenSpent(context.Background())
		if err != nil || to != "" || w.kr.writeCount() != 0 {
			t.Fatalf("got to=%q err=%v writes=%d", to, err, w.kr.writeCount())
		}
	})
}

func TestAgyDecodeAndFileStore(t *testing.T) {
	raw := `{"token":{"refresh_token":"r1"},"id_token_email":"a@x.com"}`
	if got := agyDecode("go-keyring-base64:" + base64.StdEncoding.EncodeToString([]byte(raw))); got != raw {
		t.Fatalf("base64 decode = %q", got)
	}
	f := agyFileStore{path: filepath.Join(t.TempDir(), "token")}
	if _, err := f.Read(); !errors.Is(err, errAgyNoEntry) {
		t.Fatalf("missing file err = %v", err)
	}
	if err := f.Write(raw); err != nil {
		t.Fatal(err)
	}
	if got, err := f.Read(); err != nil || got != raw {
		t.Fatalf("round-trip = %q, %v", got, err)
	}
}
