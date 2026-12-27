package gateway

import (
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"slices"
	"strconv"
	"sync"
	"testing"
	"time"

	"github.com/yetone/magpie/internal/provider"
)

// A vendor's timed limit on a key or account also holds its other models
// when a group has another credential ready (#10022).
func TestGroupSkipsTimedAccountLimit(t *testing.T) {
	const fable, opus = "claude-fable-5-2", "claude-opus-5-5"
	const keyA, keyB = "key-a", "key-b"
	const limitedFor = 300 * time.Second
	for _, x := range []struct {
		name      string
		modelOnly bool
		withSpare bool
		want      []string
	}{
		{"account limit with spare", false, true, []string{"key-a/claude-fable-5-2", "key-b/claude-opus-5-5"}},
		{"account limit without spare", false, false, []string{"key-a/claude-fable-5-2"}},
		{"model limit", true, true, []string{"key-a/claude-fable-5-2", "key-a/claude-opus-5-5"}},
	} {
		t.Run(x.name, func(t *testing.T) {
			fresh(t)
			var mu sync.Mutex
			var asked []string
			srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
				if r.Method != http.MethodPost || r.URL.Path != "/v1/messages" {
					http.NotFound(w, r)
					return
				}
				var req struct {
					Model string `json:"model"`
				}
				if err := json.NewDecoder(r.Body).Decode(&req); err != nil {
					http.Error(w, err.Error(), http.StatusBadRequest)
					return
				}
				key := r.Header.Get("X-Api-Key")
				mu.Lock()
				asked = append(asked, key+"/"+req.Model)
				mu.Unlock()

				w.Header().Set("Content-Type", "application/json")
				if key == keyA && (!x.modelOnly || req.Model == fable) {
					message := "This request would exceed your account's rate limit."
					if x.modelOnly {
						message = "Rate limit reached for model " + fable
					}
					w.Header().Set("Retry-After", strconv.Itoa(int(limitedFor/time.Second)))
					w.WriteHeader(http.StatusTooManyRequests)
					fmt.Fprintf(w, `{"type":"error","error":{"type":"rate_limit_error","message":%q}}`, message)
					return
				}
				fmt.Fprintf(w, `{"id":"msg_1","type":"message","role":"assistant","model":%q,"content":[{"type":"text","text":"pong"}],"stop_reason":"end_turn","usage":{"input_tokens":1,"output_tokens":1}}`, req.Model)
			}))
			t.Cleanup(srv.Close)

			err := provider.Save(provider.Provider{
				ID: "relay", Name: "Relay", Anthropic: srv.URL, Models: []string{fable, opus},
				Key: keyA, Keys: []provider.KeyAccount{{Key: keyB}},
			})
			if err != nil {
				t.Fatal(err)
			}
			a, b := provider.KeyID(keyA), provider.KeyID(keyB)
			members := []string{"relay/" + fable + "#" + a, "relay/" + opus + "#" + a}
			if x.withSpare {
				members = append(members, "relay/"+opus+"#"+b)
			}
			if err := provider.SaveGroup(provider.Group{Name: "Chain", Routing: provider.Ordered, Members: members}); err != nil {
				t.Fatal(err)
			}

			h := New().Handler()
			ask := func() *httptest.ResponseRecorder {
				return askGroup(h, "", "/v1/messages", `{"model":"group/chain","max_tokens":30,"messages":[{"role":"user","content":"hello"}]}`)
			}
			if x.withSpare {
				if rec := ask(); rec.Code != http.StatusOK {
					t.Fatalf("got %d, want a reply from a ready member: %s", rec.Code, rec.Body)
				}
			} else {
				for range 2 {
					rec := ask()
					if rec.Code != http.StatusTooManyRequests {
						t.Fatalf("got %d, want 429: %s", rec.Code, rec.Body)
					}
					if ra, err := strconv.Atoi(rec.Header().Get("Retry-After")); err != nil || ra <= 0 {
						t.Fatalf("Retry-After = %q, want >0", rec.Header().Get("Retry-After"))
					}
				}
			}
			mu.Lock()
			got := slices.Clone(asked)
			mu.Unlock()
			if !slices.Equal(got, x.want) {
				t.Fatalf("upstream requests %v, want %v", got, x.want)
			}
		})
	}
}
