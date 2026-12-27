package gateway

import (
	"io"
	"net/http"
	"net/http/httptest"
	"sync/atomic"
	"testing"
	"time"

	"github.com/yetone/magpie/internal/provider"
)

// An upstream that answers a transient 503 with X-Should-Retry: false is not
// retried in place on that candidate (#10269).
func TestShouldRetryFalseSkipsInPlaceRetry(t *testing.T) {
	fresh(t)
	was := retryPause
	retryPause = time.Millisecond
	t.Cleanup(func() { retryPause = was })

	var hits atomic.Int32
	up := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		io.Copy(io.Discard, r.Body)
		hits.Add(1)
		w.Header().Set("Content-Type", "application/json")
		w.Header().Set("X-Should-Retry", "false")
		w.WriteHeader(http.StatusServiceUnavailable)
		io.WriteString(w, `{"error":{"message":"temporarily unavailable","type":"server_error"}}`)
	}))
	t.Cleanup(up.Close)

	if err := provider.Save(provider.Provider{
		ID: "relay", Name: "Relay", Key: "k",
		Models: []string{"m1"}, Chat: up.URL + "/v1",
	}); err != nil {
		t.Fatal(err)
	}

	s := New()
	code, _ := sendTo(s, "/v1/chat/completions", `{"model":"relay/m1","messages":[{"role":"user","content":"hi"}]}`)
	if code != http.StatusServiceUnavailable {
		t.Fatalf("status = %d, want 503", code)
	}
	if got := hits.Load(); got != 1 {
		t.Fatalf("upstream hit %d times, want 1 when X-Should-Retry: false", got)
	}
}
