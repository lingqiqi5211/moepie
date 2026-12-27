package provider

import (
	"context"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync/atomic"
	"testing"
)

// The sign-ins and sites that send by a client of their own keep the rule
// too: what they carry isn't sent to another origin they redirect to.
func TestSignInRequestsKeepTheirOrigin(t *testing.T) {
	var reached atomic.Int32
	th := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		reached.Add(1)
		t.Errorf("%s reached the other host with %v", r.URL, r.Header)
	}))
	defer th.Close()
	vendor := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		http.Redirect(w, r, th.URL+"/taken", http.StatusTemporaryRedirect)
	}))
	defer vendor.Close()
	ctx := context.Background()
	res, err := openCodeConsoleGo(ctx, http.MethodPost, vendor.URL, map[string]string{"Cookie": "auth=1", "X-Own": "k"}, []byte("body"))
	if err != nil {
		t.Fatal(err)
	}
	res.Body.Close()
	if res.StatusCode != http.StatusTemporaryRedirect {
		t.Errorf("opencode console: %d", res.StatusCode)
	}
	for name, c := range map[string]*http.Client{"factory": factoryClient, "devin images": devinImagesClient} {
		req, err := http.NewRequestWithContext(ctx, http.MethodPost, vendor.URL, strings.NewReader("body"))
		if err != nil {
			t.Fatal(err)
		}
		req.Header.Set("Authorization", "Bearer secret")
		req.Header.Set("X-Api-Key", "secret")
		res, err := c.Do(req)
		if err != nil {
			t.Fatalf("%s: %v", name, err)
		}
		res.Body.Close()
		if res.StatusCode != http.StatusTemporaryRedirect {
			t.Errorf("%s: %d", name, res.StatusCode)
		}
	}
	if n := reached.Load(); n != 0 {
		t.Fatalf("%d requests reached the other host", n)
	}
}
