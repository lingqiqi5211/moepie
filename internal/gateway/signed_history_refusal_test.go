package gateway

import (
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"github.com/yetone/magpie/internal/provider"
)

const (
	bridgeBoundaries = `{"error":{"type":"bad_response_status_code","message":"Error handling request Signed GenAI history no longer matches its text Part boundaries"}}`
	bridgeLayout     = `{"error":{"type":"bad_response_status_code","message":"Error handling request Signed GenAI history contains content outside its Part layout"}}`
)

// The bridge's 500 for a turn it signed is the request's history, not the
// account's or a moment's: read as no credit, quota or rate limit, asked
// once (not again in place, as a passing 500 is), and no account rests
// for it, so the agent's next request, or another session's, is served.
func TestBridgeSignedHistoryRestsNobody(t *testing.T) {
	for _, b := range []string{bridgeBoundaries, bridgeLayout} {
		if f := failure(500, []byte(b)); f != failOther {
			t.Errorf("%s read as %q", b, f)
		}
		if busy(500, []byte(b)) {
			t.Errorf("busy(500, %s)", b)
		}
		if _, ok := passing(500, http.Header{}, []byte(b), 0); ok {
			t.Errorf("passing(500, %s)", b)
		}
	}
	fresh(t)
	was := retryPause
	retryPause = time.Millisecond
	t.Cleanup(func() { retryPause = was })
	up := &scripted{replies: []reply{
		{500, "application/json", bridgeBoundaries},
		{200, "text/event-stream", anthropicAnswer},
	}}
	srv := httptest.NewServer(up)
	t.Cleanup(srv.Close)
	if err := provider.Save(provider.Provider{ID: "bridge", Name: "Bridge", Key: "k", Models: []string{"gemini-3-pro"}, Anthropic: srv.URL}); err != nil {
		t.Fatal(err)
	}
	s := New()
	c := candidate{p: provider.Provider{ID: "bridge", Name: "Bridge"}, model: "gemini-3-pro"}
	for _, b := range []string{bridgeBoundaries, bridgeLayout} {
		if r := s.restAfterMarked(c, 500, http.Header{}, []byte(b), false); r.By != "off" || r.Until.After(time.Now()) {
			t.Errorf("restAfterMarked(500, %s) = %+v", b, r)
		}
	}
	code, body := sendTo(s, "/v1/messages", `{"model":"bridge/gemini-3-pro","max_tokens":10,"stream":true,"messages":[{"role":"user","content":"hi"}]}`)
	if code != 500 || !strings.Contains(body, "Signed GenAI history") {
		t.Fatalf("status %d: %s", code, body)
	}
	if up.n != 1 {
		t.Fatalf("upstream asked %d times, want 1", up.n)
	}
	r := lastRoute(s)
	if len(r.Tries) != 1 || r.Tries[0].Fail != failOther || r.Tries[0].Rest != nil {
		t.Fatalf("tries: %+v", r.Tries)
	}
	if _, rested := restOf("bridge"); rested {
		t.Fatal("the account rested for the bridge's signed-history refusal")
	}
	if code, body := sendTo(s, "/v1/messages", `{"model":"bridge/gemini-3-pro","max_tokens":10,"stream":true,"messages":[{"role":"user","content":"hi"}]}`); code != 200 {
		t.Fatalf("the next request: %d %s", code, body)
	}
}
