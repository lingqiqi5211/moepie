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
	"sync/atomic"
	"testing"
	"time"

	"github.com/yetone/magpie/internal/proc"
)

type agyFakeKeyring struct {
	value   string
	readErr error
	keeps   func(string) string
	writes  []string
}

func (k *agyFakeKeyring) Where() string { return "the test's keyring" }

func (k *agyFakeKeyring) Read() (string, error) {
	if k.readErr != nil {
		return "", k.readErr
	}
	if k.value == "" {
		return "", errAgyNoEntry
	}
	return k.value, nil
}

func (k *agyFakeKeyring) Write(v string) error {
	k.writes = append(k.writes, v)
	if k.keeps != nil {
		v = k.keeps(v)
	}
	k.value = v
	return nil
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
	googleState.Unlock()

	oldKR, oldFam, oldEnv := agyKeyringHere, agyFamily, agyEnvOf
	agyKeyringHere = func() (agyKeyring, error) { return w.kr, nil }
	agyFamily = func(context.Context) ([]proc.Kin, error) { return nil, nil }
	agyEnvOf = func(context.Context, int, ...string) (map[string]string, error) { return nil, proc.ErrNoEnv }
	t.Cleanup(func() {
		agyKeyringHere, agyFamily, agyEnvOf = oldKR, oldFam, oldEnv
	})

	srv := httptest.NewServer(http.HandlerFunc(func(rw http.ResponseWriter, r *http.Request) {
		w.google.Add(1)
		_ = r.ParseForm()
		if !w.googleUp.Load() {
			rw.WriteHeader(http.StatusBadGateway)
			return
		}
		if w.refuse.Load() || r.Form.Get("client_id") != antigravityApp.clientID || r.Form.Get("refresh_token") != "rb" {
			rw.WriteHeader(http.StatusBadRequest)
			_, _ = rw.Write([]byte(`{"error":"invalid_grant","error_description":"Token has been expired or revoked."}`))
			return
		}
		_, _ = rw.Write([]byte(`{"access_token":"fresh-b","expires_in":3599,"token_type":"Bearer"}`))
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
	got, err := agyParse(w.kr.value)
	if err != nil {
		t.Fatalf("keyring value unreadable: %v", err)
	}
	if got.Email != "b@x.com" || got.refreshToken() != "rb" || got.accessToken() != "fresh-b" {
		t.Fatalf("keyring got email=%q rt=%q acc=%q", got.Email, got.refreshToken(), got.accessToken())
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
	if len(w.kr.writes) != 0 {
		t.Fatalf("proxy-mode SwitchLogin unexpectedly wrote keyring: %d writes", len(w.kr.writes))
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
	if len(w.kr.writes) != 1 {
		t.Fatalf("expected 1 keyring write, got %d", len(w.kr.writes))
	}
	got, _ := agyParse(w.kr.value)
	if got.Email != "b@x.com" || got.refreshToken() != "rb" {
		t.Fatalf("keyring = %+v", got)
	}
}

func TestSwitchAgyLoginWritesKeyringEvenInProxyMode(t *testing.T) {
	w := agyWorld(t)
	if err := SwitchAgyLogin("b@x.com"); err != nil {
		t.Fatalf("SwitchAgyLogin: %v", err)
	}
	got, _ := agyParse(w.kr.value)
	if got.Email != "b@x.com" || got.refreshToken() != "rb" {
		t.Fatalf("keyring = %+v", got)
	}
}

func TestAntigravitySwitchSafetyRefusals(t *testing.T) {
	t.Run("running app or agy refused", func(t *testing.T) {
		w := agyWorld(t)
		agyFamily = func(context.Context) ([]proc.Kin, error) {
			return []proc.Kin{
				{PID: 10, PPID: 1, Args: `C:\Users\me\AppData\Local\Programs\antigravity\Antigravity.exe`},
				{PID: 20, PPID: 1, Args: `C:\Users\me\AppData\Local\Programs\agy\agy.exe chat`},
				{PID: 21, PPID: 10, Args: `C:\Users\me\AppData\Local\Programs\antigravity\Antigravity.exe --type=renderer`},
			}, nil
		}
		err := SwitchAgyLogin("b@x.com")
		var busy *AgyRunning
		if !errors.As(err, &busy) || !busy.App || len(busy.PIDs) != 1 || busy.PIDs[0] != 20 {
			t.Fatalf("got err=%v (busy=%+v)", err, busy)
		}
		if len(w.kr.writes) != 0 {
			t.Fatal("keyring written while agy/app running")
		}
	})

	t.Run("ssh agy ignored", func(t *testing.T) {
		w := agyWorld(t)
		agyFamily = func(context.Context) ([]proc.Kin, error) {
			return []proc.Kin{{PID: 20, PPID: 1, Args: "/usr/local/bin/agy chat"}}, nil
		}
		agyEnvOf = func(context.Context, int, ...string) (map[string]string, error) {
			return map[string]string{"SSH_CONNECTION": "1.2.3.4 22 5.6.7.8 22"}, nil
		}
		if err := SwitchAgyLogin("b@x.com"); err != nil {
			t.Fatalf("ssh agy should not block switch: %v", err)
		}
		if len(w.kr.writes) != 1 {
			t.Fatalf("writes = %d", len(w.kr.writes))
		}
	})

	t.Run("active conversation refuses", func(t *testing.T) {
		w := agyWorld(t)
		dir := filepath.Join(w.home, ".gemini", "antigravity-cli", "conversations")
		if err := os.MkdirAll(dir, 0o700); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(filepath.Join(dir, "c.db-wal"), []byte("x"), 0o600); err != nil {
			t.Fatal(err)
		}
		err := SwitchAgyLogin("b@x.com")
		if err == nil || !strings.Contains(err.Error(), "middle of a turn") {
			t.Fatalf("err = %v", err)
		}
		if len(w.kr.writes) != 0 {
			t.Fatal("keyring written during active turn")
		}
	})

	t.Run("revoked token refuses", func(t *testing.T) {
		w := agyWorld(t)
		w.refuse.Store(true)
		err := SwitchAgyLogin("b@x.com")
		if err == nil || !strings.Contains(err.Error(), "Google no longer takes") {
			t.Fatalf("err = %v", err)
		}
		if len(w.kr.writes) != 0 {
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
		got, _ := agyParse(w.kr.value)
		if got.accessToken() != "old-b" {
			t.Fatalf("access = %q", got.accessToken())
		}
		// expired token refuses when Google is down
		googleState.Lock()
		delete(googleState.tokens, "rb")
		googleState.Unlock()
		w.kr.value = agyValue("a@x.com", "ra", "acc-a", time.Now().Add(time.Hour))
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
		before := w.kr.value
		w.kr.keeps = func(v string) string {
			if strings.Contains(v, "fresh-b") {
				return agyValue("wrong@x.com", "r-wrong", "acc-w", time.Now().Add(time.Hour))
			}
			return v
		}
		err := SwitchAgyLogin("b@x.com")
		if err == nil || !strings.Contains(err.Error(), "didn't keep") {
			t.Fatalf("err = %v", err)
		}
		if w.kr.value != before {
			t.Fatalf("keyring not rolled back: %q", w.kr.value)
		}
	})

	t.Run("already signed in skips rewrite", func(t *testing.T) {
		w := agyWorld(t)
		agyFamily = func(context.Context) ([]proc.Kin, error) {
			return []proc.Kin{{PID: 10, PPID: 1, Args: "/Applications/Antigravity.app/Contents/MacOS/Electron"}}, nil
		}
		if err := SwitchAgyLogin("a@x.com"); err != nil {
			t.Fatalf("already-on-account switch failed: %v", err)
		}
		if len(w.kr.writes) != 0 {
			t.Fatalf("expected 0 writes, got %d", len(w.kr.writes))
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
