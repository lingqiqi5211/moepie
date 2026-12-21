package provider

import (
	"context"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"
)

func TestImportAgyCLI(t *testing.T) {
	agySignInWorld(t, &fakeAgySignIn{})
	legacy := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch r.FormValue("refresh_token") {
		case "1//dead":
			w.WriteHeader(http.StatusBadRequest)
			io.WriteString(w, `{"error":"invalid_grant","error_description":"Token has been expired or revoked."}`)
		case "1//badclient":
			w.WriteHeader(http.StatusUnauthorized)
			io.WriteString(w, `{"error":"invalid_client"}`)
		case "1//network":
			w.WriteHeader(http.StatusBadGateway)
			io.WriteString(w, `{"error":"unauthorized"}`)
		default:
			w.WriteHeader(http.StatusUnauthorized)
			io.WriteString(w, `{"error":"unauthorized_client","error_description":"Unauthorized"}`)
		}
	}))
	t.Cleanup(legacy.Close)
	googleTokenURL = legacy.URL
	var calls int
	agyRefreshUnified = func(_ context.Context, raw string) (string, error) {
		calls++
		s, err := agyParse(raw)
		if !agyUnified(raw) || err != nil || s.refreshToken() == "" {
			return "", errors.New("missing unified refresh token")
		}
		at := "at-u"
		switch s.refreshToken() {
		case "1//unknown":
			at = "at-no-userinfo"
		case "1//other":
			return agyUnifiedValue("other@x.com", s.refreshToken(), at, time.Now().Add(time.Hour)), nil
		case "1//absent":
			return "", errNoAgyCLI
		}
		return agyUnifiedValue("u@x.com", s.refreshToken(), at, time.Now().Add(time.Hour)), nil
	}
	importOne := func(file, status string) ImportedAccount {
		t.Helper()
		rows, err := ImportGoogleAccounts(context.Background(), "antigravity", []string{file})
		if err != nil || len(rows) != 1 || rows[0].Status != status {
			t.Fatalf("import = %+v, %v, want %s", rows, err, status)
		}
		if b, _ := json.Marshal(rows); strings.Contains(string(b), "1//") || strings.Contains(string(b), "at-u") {
			t.Fatal("token in import result")
		}
		return rows[0]
	}
	importOne("1//dead", "failed")
	importOne("1//network", "failed")
	importOne("1//badclient", "failed")
	if calls != 0 {
		t.Fatal("retried a revoked token, an invalid client or a server failure with agy")
	}
	if got := importOne("1//new", "added"); got.User != "u@x.com" {
		t.Fatalf("bare token owner = %q", got.User)
	}
	if a := googleAuthOf(t, findLogin(t, "u@x.com")); a.Client != agyClientUnified || a.RefreshToken != "1//new" {
		t.Fatal("bare token was not stored as a unified account")
	}
	importOne("1//new", "exists")
	if calls != 1 {
		t.Fatal("duplicate bare import renewed twice")
	}
	importOne(`{"unified":true,"refresh_token":"1//new"}`, "exists")
	importOne(`{"email":"wrong@x.com","refresh_token":"1//wrong"}`, "failed")
	importOne("1//other", "failed")
	importOne(agyUnifiedValue("u@x.com", "1//unknown", "old", time.Now()), "failed")
	if got := importOne("1//absent", "failed"); !strings.Contains(got.Error, "agy") {
		t.Errorf("missing CLI error = %q", got.Error)
	}
	if s, _ := agyUnifiedOf(agyUnifiedSaved("u@x.com")); s.refreshToken() != "1//new" || len(googleLogins("antigravity")) != 1 {
		t.Fatal("failed verification changed the saved account")
	}
}
