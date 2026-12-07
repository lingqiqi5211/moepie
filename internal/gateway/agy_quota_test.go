package gateway

import (
	"io"
	"net/http"
	"net/http/httptest"
	"strconv"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/yetone/magpie/internal/provider"
)

const agyQuotaNotice = "Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 1h18m40s."

func agyQuotaStream(text string) string {
	lines := []string{
		"event: message_start\ndata: " + `{"type":"message_start","message":{"id":"msg_1","type":"message","role":"assistant","model":"m","content":[],"stop_reason":null,"usage":{"input_tokens":0,"output_tokens":0}}}`,
	}
	if text != "" {
		lines = append(lines,
			"event: content_block_start\ndata: "+`{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}`,
			"event: content_block_delta\ndata: "+`{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"`+text+`"}}`,
			"event: content_block_stop\ndata: "+`{"type":"content_block_stop","index":0}`)
	}
	return sse(append(lines, "event: error\ndata: "+`{"type":"error","error":{"type":"rate_limit_error","message":"agy bridge: Antigravity quota reached: `+agyQuotaNotice+`"}}`)...)
}

func TestAgyCLIQuotaNoticeRestsUntilItsResetAndFallsOver(t *testing.T) {
	fresh(t)
	a := &scripted{replies: []reply{{200, "text/event-stream", agyQuotaStream("")}}}
	b := &scripted{replies: []reply{{200, "", chatOK}}}
	scriptedOn(t, "a", provider.Anthropic, a)
	scriptedOn(t, "b", provider.Chat, b)
	if err := provider.SaveGroup(provider.Group{Name: "G", Members: []string{"a/m", "b/m"}, Routing: provider.Ordered}); err != nil {
		t.Fatal(err)
	}
	s := New()
	code, body := postAs(t, s, "", `{"model":"group/g","stream":true,"messages":[{"role":"user","content":"hi"}]}`)
	if code != 200 || !strings.Contains(body, "hello") || strings.Contains(body, "quota") || a.n != 1 || b.n != 1 {
		t.Fatalf("%d %s (a %d, b %d)", code, body, a.n, b.n)
	}
	r := lastRoute(s)
	if len(r.Tries) != 2 || r.Tries[0].Fail != failQuota || r.Tries[0].Rest == nil {
		t.Fatalf("the used-up try: %+v", r.Tries)
	}
	want := time.Hour + 18*time.Minute + 40*time.Second
	if d := time.Until(r.Tries[0].Rest.Until); r.Tries[0].Rest.By != "resets" || d < want-time.Minute || d > want {
		t.Fatalf("a rests %v by %q, not the %v its quota resets in", d, r.Tries[0].Rest.By, want)
	}
	if code, _ := postAs(t, s, "", `{"model":"group/g","messages":[{"role":"user","content":"again"}]}`); code != 200 || a.n != 1 || b.n != 2 {
		t.Fatalf("next turn %d (a %d, b %d)", code, a.n, b.n)
	}
}

func TestAgyCLIQuotaNoticeMidReplyStillRests(t *testing.T) {
	fresh(t)
	a := &scripted{replies: []reply{{200, "text/event-stream", agyQuotaStream("PARTIAL answer")}}}
	scriptedOn(t, "a", provider.Anthropic, a)
	s := New()
	_, body := postAs(t, s, "", `{"model":"a/m","stream":true,"messages":[{"role":"user","content":"hi"}]}`)
	if !strings.Contains(body, "PARTIAL answer") || !strings.Contains(body, "Individual quota reached") {
		t.Fatalf("the client got %s", body)
	}
	rest, ok := restOf("a/m")
	want := time.Hour + 18*time.Minute + 40*time.Second
	if !ok || rest.By != "resets" {
		t.Fatalf("a rests %+v (%v)", rest, ok)
	}
	if d := time.Until(rest.Until); d < want-time.Minute || d > want {
		t.Fatalf("a rests %v, not %v", d, want)
	}
}

func TestAgyQuotaNoticeResetIsRead(t *testing.T) {
	for _, c := range []struct {
		body string
		want time.Duration
	}{
		{agyQuotaNotice, time.Hour + 18*time.Minute + 40*time.Second},
		{"Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 45m2s.", 45*time.Minute + 2*time.Second},
		{"Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 26s.", 26 * time.Second},
		{"Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 120h5m0s.", 120*time.Hour + 5*time.Minute},
		{"Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 4h.", 4 * time.Hour},
		{"Individual quota reached. Please upgrade your subscription to increase your limits.", 0},
	} {
		if got := resetsAfter([]byte(c.body)); got != c.want {
			t.Errorf("%s: %v, want %v", c.body, got, c.want)
		}
	}
}

func TestAgyCLIQuotaRestsTheModelNotTheAccount(t *testing.T) {
	for _, said := range []string{
		"agy bridge: Antigravity quota reached: " + agyQuotaNotice,
		"You have exhausted your capacity on this model. Your quota will reset after 1h18m40s.",
	} {
		t.Run(said[:20], func(t *testing.T) {
			fresh(t)
			acct := func(model string) candidate {
				return candidate{p: provider.PluginForTest("agy-cli", "agy-cli"), model: model, rest: "agy-cli"}
			}
			opus, carbon := acct("claude-opus-5-5"), acct("gemini-4-carbon")
			s := &Server{}
			r := s.restAfter(opus, http.StatusTooManyRequests, http.Header{}, []byte(`{"type":"error","error":{"type":"rate_limit_error","message":"`+said+`"}}`))
			if r.Why != failQuota || r.By != "resets" || r.Key != opus.restID() || r.Model != opus.model {
				t.Fatalf("rest: %+v", r)
			}
			if _, _, held := timedHeld([]candidate{opus}); !held {
				t.Fatal("Opus, refused until its reset, is asked again")
			}
			if r, ok := restingOf(carbon); ok {
				t.Fatalf("Gemini 4 Carbon rests with Opus: %+v", r)
			}
			if _, _, held := timedHeld([]candidate{carbon}); held {
				t.Fatal("Gemini 4 Carbon is answered Opus's 429 from the rest")
			}
		})
	}
	for _, c := range []struct {
		p    provider.Provider
		said string
	}{
		{provider.PluginForTest("agy-cli", "agy-cli"), "Quota exceeded. Resets in 1h."},
		{provider.PluginForTest("other", "other"), agyQuotaNotice},
	} {
		fresh(t)
		other := candidate{p: c.p, model: "m", rest: c.p.ID}
		if r := (&Server{}).restAfter(other, http.StatusTooManyRequests, http.Header{}, []byte(`{"type":"error","error":{"type":"rate_limit_error","message":"`+c.said+`"}}`)); r.Key != other.restKey() {
			t.Fatalf("%s %q rested %+v, want the account", c.p.ID, c.said, r)
		}
	}
}

func TestAgyCLIQuotaLeavesTheOtherPoolAsked(t *testing.T) {
	var mu sync.Mutex
	var paths []string
	t.Setenv("FAKE_NO_FREE", "1")
	pid := besideFake(t, "agy-cli", http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		mu.Lock()
		paths = append(paths, r.URL.Path)
		mu.Unlock()
		w.Header().Set("Content-Type", "application/json")
		if strings.HasSuffix(r.URL.Path, "/messages") {
			w.WriteHeader(http.StatusTooManyRequests)
			io.WriteString(w, `{"type":"error","error":{"type":"rate_limit_error","message":"agy bridge: Antigravity quota reached: `+agyQuotaNotice+`"}}`)
			return
		}
		w.Header().Set("Content-Type", "text/event-stream")
		io.WriteString(w, sse(`data: {"choices":[{"delta":{"content":"hello"}}]}`,
			`data: {"choices":[{"delta":{},"finish_reason":"stop"}]}`, `data: [DONE]`))
	}))
	s := New()
	if code, body := postAs(t, s, "", `{"model":"`+pid+`/fake-claude","messages":[{"role":"user","content":"hi"}]}`); code != http.StatusTooManyRequests {
		t.Fatalf("the Claude model answered %d %s", code, body)
	}
	code, body := postAs(t, s, "", `{"model":"`+pid+`/fake-1","messages":[{"role":"user","content":"hi"}]}`)
	mu.Lock()
	defer mu.Unlock()
	if code != 200 || !strings.Contains(body, "hello") {
		t.Fatalf("the other pool's model: %d %s (vendor asked %v)", code, body, paths)
	}
}

const agyThirdPartyNotice = "Third-party quota reached. Please switch to Gemini models or upgrade your subscription to increase your limits. Resets in 3h22m19s."
const agyThirdPartyReset = 3*time.Hour + 22*time.Minute + 19*time.Second

func TestAgyThirdPartyQuotaRestsTheModelUntilItsReset(t *testing.T) {
	if got := resetsAfter([]byte(agyThirdPartyNotice)); got != agyThirdPartyReset {
		t.Fatalf("the notice's reset reads %v, want %v", got, agyThirdPartyReset)
	}
	for _, said := range []string{
		"agy bridge: Antigravity quota reached: " + agyThirdPartyNotice,
		agyThirdPartyNotice,
	} {
		fresh(t)
		acct := func(model string) candidate {
			return candidate{p: provider.PluginForTest("agy-cli", "agy-cli"), model: model, rest: "agy-cli"}
		}
		opus, gemini := acct("claude-opus-5-5"), acct("gemini-4-carbon")
		r := (&Server{}).restAfter(opus, http.StatusTooManyRequests, http.Header{}, []byte(`{"type":"error","error":{"type":"rate_limit_error","message":"`+said+`"}}`))
		if r.Why != failQuota || r.Key != opus.restID() || r.Model != opus.model {
			t.Fatalf("%q rested %+v, want the model %s", said, r, opus.restID())
		}
		if d := time.Until(r.Until); r.By != "resets" || d < agyThirdPartyReset-time.Minute || d > agyThirdPartyReset {
			t.Fatalf("%q: Opus rests %v by %q, not the %v the notice says", said, d, r.By, agyThirdPartyReset)
		}
		if r, ok := restingOf(gemini); ok {
			t.Fatalf("Gemini rests with Claude's pool: %+v", r)
		}
		if _, _, held := timedHeld([]candidate{gemini}); held {
			t.Fatal("Gemini is answered Claude's 429 from the rest")
		}
	}
}

func TestAgyThirdPartyQuotaThroughThePlugin(t *testing.T) {
	var mu sync.Mutex
	var claude, other int
	t.Setenv("FAKE_NO_FREE", "1")
	pid := besideFake(t, "agy-cli", http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		mu.Lock()
		defer mu.Unlock()
		if strings.HasSuffix(r.URL.Path, "/messages") {
			claude++
			w.WriteHeader(http.StatusTooManyRequests)
			io.WriteString(w, `{"type":"error","error":{"type":"rate_limit_error","message":"agy bridge: Antigravity quota reached: `+agyThirdPartyNotice+`"}}`)
			return
		}
		other++
		w.Header().Set("Content-Type", "text/event-stream")
		io.WriteString(w, sse(`data: {"choices":[{"delta":{"content":"hello"}}]}`,
			`data: {"choices":[{"delta":{},"finish_reason":"stop"}]}`, `data: [DONE]`))
	}))
	s := New()
	post := func(model string) *httptest.ResponseRecorder {
		rec := httptest.NewRecorder()
		s.Handler().ServeHTTP(rec, httptest.NewRequest("POST", "/v1/chat/completions", strings.NewReader(`{"model":"`+pid+`/`+model+`","messages":[{"role":"user","content":"hi"}]}`)))
		return rec
	}
	for i := range 2 {
		rec := post("fake-claude")
		if rec.Code != http.StatusTooManyRequests || strings.Contains(rec.Body.String(), `"content":"`) {
			t.Fatalf("the Claude model, ask %d: %d %s", i+1, rec.Code, rec.Body.String())
		}
		ra, _ := strconv.Atoi(rec.Header().Get("Retry-After"))
		if d := time.Duration(ra) * time.Second; d < agyThirdPartyReset-time.Minute || d > agyThirdPartyReset+time.Second {
			t.Fatalf("ask %d: Retry-After %q, want the notice's %v", i+1, rec.Header().Get("Retry-After"), agyThirdPartyReset)
		}
	}
	rec := post("fake-1")
	mu.Lock()
	defer mu.Unlock()
	if rec.Code != 200 || !strings.Contains(rec.Body.String(), "hello") {
		t.Fatalf("the other pool's model: %d %s", rec.Code, rec.Body.String())
	}
	if claude != 1 || other != 1 {
		t.Fatalf("the vendor was asked for Claude %d times and the other model %d, want once each", claude, other)
	}
}

const agyTUIThirdParty = "agy-tui: Antigravity quota reached: Third-party quota reached. Please switch to Gemini models or upgrade your subscription to increase your limits. Resets in 4h41m53s."

const agyTUIThirdPartyReset = 4*time.Hour + 41*time.Minute + 53*time.Second

func TestAgyTUIQuotaRestsTheModelNotTheAccount(t *testing.T) {
	for _, said := range []string{
		agyTUIThirdParty,
		"agy-tui: Antigravity quota reached: Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 4h41m53s.",
	} {
		t.Run(said[36:58], func(t *testing.T) {
			fresh(t)
			acct := func(model string) candidate {
				return candidate{p: provider.PluginForTest("agy-tui", "agy-tui"), model: model, rest: "agy-tui"}
			}
			opus, neon := acct("claude-opus-5-5"), acct("gemini-4-neon")
			r := (&Server{}).restAfter(opus, http.StatusTooManyRequests, http.Header{"Retry-After": {"16913"}}, []byte(`{"type":"error","error":{"type":"rate_limit_error","message":"`+said+`"}}`))
			if r.Why != failQuota || r.Key != opus.restID() || r.Model != opus.model {
				t.Fatalf("rest: %+v, want the model %s", r, opus.restID())
			}
			if d := time.Until(r.Until); r.By != "resets" || d < agyTUIThirdPartyReset-time.Minute || d > agyTUIThirdPartyReset {
				t.Fatalf("Opus rests %v by %q, not the %v the notice says", d, r.By, agyTUIThirdPartyReset)
			}
			if _, _, held := timedHeld([]candidate{opus}); !held {
				t.Fatal("Opus, refused until its reset, is asked again")
			}
			if r, ok := restingOf(neon); ok {
				t.Fatalf("Gemini 4 Neon rests with Opus's pool: %+v", r)
			}
			if _, _, held := timedHeld([]candidate{neon}); held {
				t.Fatal("Gemini 4 Neon is answered Opus's 429 from the rest")
			}
		})
	}
	// relay framing of agy-tui's notice rests the model on the key, not the whole key
	fresh(t)
	c := candidate{p: provider.Provider{ID: "relay", Key: "k"}, model: "claude-opus-5-5", rest: "relay"}
	if r := (&Server{}).restAfter(c, http.StatusTooManyRequests, http.Header{}, []byte(`{"error":{"message":"`+agyTUIThirdParty+`","type":"rate_limit_error"}}`)); r.Key != c.restID() || r.Model != c.model {
		t.Fatalf("agy-tui's refusal through a relay rested %+v, want the model", r)
	}
}

func TestAgyTUIQuotaThroughThePlugin(t *testing.T) {
	var mu sync.Mutex
	var claude, other int
	t.Setenv("FAKE_NO_FREE", "1")
	pid := besideFake(t, "agy-tui", http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		mu.Lock()
		defer mu.Unlock()
		if strings.HasSuffix(r.URL.Path, "/messages") {
			claude++
			w.Header().Set("Retry-After", "16913")
			w.WriteHeader(http.StatusTooManyRequests)
			io.WriteString(w, `{"type":"error","error":{"type":"rate_limit_error","message":"`+agyTUIThirdParty+`"}}`)
			return
		}
		other++
		w.Header().Set("Content-Type", "text/event-stream")
		io.WriteString(w, sse(`data: {"choices":[{"delta":{"content":"hello"}}]}`,
			`data: {"choices":[{"delta":{},"finish_reason":"stop"}]}`, `data: [DONE]`))
	}))
	s := New()
	for i := range 2 {
		if code, body := postAs(t, s, "", `{"model":"`+pid+`/fake-claude","messages":[{"role":"user","content":"hi"}]}`); code != http.StatusTooManyRequests {
			t.Fatalf("the Claude model, ask %d: %d %s", i+1, code, body)
		}
	}
	code, body := postAs(t, s, "", `{"model":"`+pid+`/fake-1","messages":[{"role":"user","content":"hi"}]}`)
	mu.Lock()
	defer mu.Unlock()
	if code != 200 || !strings.Contains(body, "hello") {
		t.Fatalf("the Gemini pool's model: %d %s", code, body)
	}
	if claude != 1 || other != 1 {
		t.Fatalf("the vendor was asked for Claude %d times and the other model %d, want once each", claude, other)
	}
}
