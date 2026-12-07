package gateway

import (
	"context"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"slices"
	"strings"
	"sync"
	"testing"
	"time"
	"unicode/utf8"

	"github.com/yetone/magpie/internal/provider"
)

func TestJinaSearchAPI(t *testing.T) {
	t.Setenv("XDG_CONFIG_HOME", t.TempDir())
	raw, err := os.ReadFile("testdata/jina_search.json")
	if err != nil {
		t.Fatal(err)
	}
	var mu sync.Mutex
	var got map[string]any
	var line, auth, respondWith string
	answer := func(w http.ResponseWriter) { w.Write(raw) }
	f := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		b, _ := io.ReadAll(r.Body)
		var body map[string]any
		json.Unmarshal(b, &body)
		mu.Lock()
		got = body
		line = r.Method + " " + r.URL.Path + " " + r.Header.Get("Content-Type") + " " + r.Header.Get("Accept")
		auth = r.Header.Get("Authorization")
		respondWith = r.Header.Get("X-Respond-With")
		a := answer
		mu.Unlock()
		w.Header().Set("Content-Type", "application/json")
		a(w)
	}))
	t.Cleanup(f.Close)
	s := New()
	a := provider.SearchAPI{Vendor: "jina", Key: "jina_secret_key_value", URL: f.URL}

	pages, err := s.askSearchAPI(context.Background(), a, "go 1.24 release notes")
	if err != nil {
		t.Fatal(err)
	}
	if len(pages) != 2 ||
		pages[0].URL != "https://go.dev/doc/devel/release" ||
		pages[0].Title != "Release History - The Go Programming Language" ||
		pages[0].Age != "2 days ago" ||
		pages[1].URL != "https://go.dev/doc/go1.24" ||
		pages[1].Age != "2025-02-11T00:00:00Z" {
		t.Fatalf("pages %+v", pages)
	}
	if line != "POST / application/json application/json" || auth != "Bearer jina_secret_key_value" || respondWith != "no-content" {
		t.Fatalf("asked %q auth=%q X-Respond-With=%q", line, auth, respondWith)
	}
	if len(got) != 2 || got["q"] != "go 1.24 release notes" || got["num"] != float64(6) {
		t.Fatalf("body %v", got)
	}

	for _, c := range []struct {
		status int
		retry  string
		body   string
		want   int
		why    string
		said   string
	}{
		{
			401, "",
			`{"data":null,"code":401,"name":"AuthenticationFailedError","status":40102,"message":"Invalid API key jina_secret_key_value, please get a new one from https://jina.ai","readableMessage":"AuthenticationFailedError: Invalid API key"}`,
			401, "turned away", "Invalid API key",
		},
		{
			402, "",
			`{"data":null,"code":402,"name":"InsufficientBalanceError","status":40203,"message":"Account balance not enough to run this query, please recharge.","readableMessage":"InsufficientBalanceError: Account balance not enough to run this query, please recharge."}`,
			402, "out of credit", "Account balance not enough",
		},
		{
			429, "45",
			`{"detail":"Rate limit exceeded. Too many requests or tokens per minute.","code":"RATE_LIMIT_EXCEEDED"}`,
			429, "rate limited", "Rate limit exceeded",
		},
		{
			400, "",
			`{"data":null,"code":400,"name":"ParamValidationError","status":40001,"message":"40001","readableMessage":"ParamValidationError(num): Rejected by validator (v) => v >= 0 && v <= 20. jina_secret_key_value"}`,
			0, "", "ParamValidationError(num)",
		},
	} {
		mu.Lock()
		answer = func(w http.ResponseWriter) {
			if c.retry != "" {
				w.Header().Set("Retry-After", c.retry)
			}
			w.WriteHeader(c.status)
			io.WriteString(w, c.body)
		}
		mu.Unlock()
		_, err := s.askSearchAPI(context.Background(), a, "q")
		if err == nil || !strings.Contains(err.Error(), c.said) || strings.Contains(err.Error(), "jina_secret_key_value") {
			t.Fatalf("%d: %v", c.status, err)
		}
		var r searchRefused
		if refused := errors.As(err, &r); refused != (c.want != 0) || refused && r.status != c.want {
			t.Fatalf("%d: %#v", c.status, err)
		}
		if c.want != 0 {
			if _, why := searchRestFor("jina", r.status, r.retryAfter, time.Now()); why != c.why {
				t.Errorf("%d rests as %q", c.status, why)
			}
		}
	}
	if v, ok := provider.SearchVendorOf("jina"); !ok || v.Name != "Jina" || v.Base != "https://s.jina.ai" || v.KeyOptional ||
		v.KeysURL != "https://jina.ai/api-dashboard/key-manager" {
		t.Errorf("vendor %+v", v)
	}
}

func TestOllamaSearchAPI(t *testing.T) {
	t.Setenv("XDG_CONFIG_HOME", t.TempDir())
	var mu sync.Mutex
	var bodies []struct {
		Query      string `json:"query"`
		MaxResults int    `json:"max_results"`
	}
	var requests []string
	f := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		var body struct {
			Query      string `json:"query"`
			MaxResults int    `json:"max_results"`
		}
		json.NewDecoder(r.Body).Decode(&body)
		mu.Lock()
		bodies = append(bodies, body)
		requests = append(requests, r.Method+" "+r.URL.Path+" "+r.Header.Get("Content-Type")+" "+r.Header.Get("Authorization"))
		mu.Unlock()
		w.Header().Set("Content-Type", "application/json")
		io.WriteString(w, `{"results":[
			{"title":"Go downloads","url":"https://go.dev/dl/","content":"Go 1.27.1 is out."},
			{"title":"Go release history","url":"https://go.dev/doc/devel/release","content":"Every Go release is listed here."}
		]}`)
	}))
	t.Cleanup(f.Close)

	s := New()
	a := provider.SearchAPI{Vendor: "ollama", Key: "ollama-k", URL: f.URL}
	pages, err := s.askSearchAPI(context.Background(), a, "latest go")
	if err != nil {
		t.Fatal(err)
	}
	if len(pages) != 2 || pages[0].Title != "Go downloads" || pages[0].URL != "https://go.dev/dl/" ||
		pages[0].Text != "Go 1.27.1 is out." {
		t.Fatalf("pages %+v", pages)
	}
	mu.Lock()
	defer mu.Unlock()
	if len(requests) != 1 || requests[0] != "POST /api/web_search application/json Bearer ollama-k" {
		t.Fatalf("requests %q", requests)
	}
	if bodies[0].Query != "latest go" || bodies[0].MaxResults != searchHits {
		t.Fatalf("bodies %+v", bodies)
	}
	if v, ok := provider.SearchVendorOf("ollama"); !ok || v.Base != "https://ollama.com" ||
		v.KeysURL != "https://ollama.com/settings/keys" || !slices.Equal(v.Paths, []string{"/api/web_search"}) {
		t.Errorf("vendor %+v", v)
	}
}

func TestContextDevSearchAPI(t *testing.T) {
	t.Setenv("XDG_CONFIG_HOME", t.TempDir())
	ok, err := os.ReadFile("testdata/contextdev/search.json")
	if err != nil {
		t.Fatal(err)
	}
	keyless, err := os.ReadFile("testdata/contextdev/keyless_refused.json")
	if err != nil {
		t.Fatal(err)
	}
	type ask struct {
		line, auth string
		body       map[string]any
	}
	var mu sync.Mutex
	var asked []ask
	status, reply, retry := 200, ok, ""
	f := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		b, _ := io.ReadAll(r.Body)
		var body map[string]any
		json.Unmarshal(b, &body)
		mu.Lock()
		asked = append(asked, ask{r.Method + " " + r.URL.Path + " " + r.Header.Get("Content-Type"), r.Header.Get("Authorization"), body})
		st, rep, ra := status, reply, retry
		mu.Unlock()
		w.Header().Set("Content-Type", "application/json")
		if ra != "" {
			w.Header().Set("Retry-After", ra)
		}
		w.WriteHeader(st)
		w.Write(rep)
	}))
	t.Cleanup(f.Close)
	last := func() ask {
		mu.Lock()
		defer mu.Unlock()
		return asked[len(asked)-1]
	}
	s := New()
	const key = "ctxt_secret_0123456789abcdef"
	a := provider.SearchAPI{Vendor: "contextdev", Key: key, URL: f.URL}

	pages, err := s.askSearchAPI(context.Background(), a, "latest Next.js release")
	if err != nil {
		t.Fatal(err)
	}
	if len(pages) != 3 ||
		pages[0].URL != "https://www.npmjs.com/package/next" || pages[0].Title != "Next.js" ||
		pages[2].URL != "https://nextjs.org/blog" || pages[2].Title != "https://nextjs.org/blog" {
		t.Fatalf("pages %+v", pages)
	}
	got := last()
	if got.line != "POST /v1/web/search application/json" || got.auth != "Bearer "+key {
		t.Fatalf("asked %q auth=%q", got.line, got.auth)
	}
	if len(got.body) != 2 || got.body["query"] != "latest Next.js release" || got.body["numResults"] != float64(searchHits) {
		t.Fatalf("body %v", got.body)
	}

	if _, err := s.askSearchAPI(context.Background(), a, strings.Repeat("搜", 600)); err != nil {
		t.Fatal(err)
	}
	if q, _ := last().body["query"].(string); utf8.RuneCountInString(q) != contextDevQueryMax {
		t.Fatalf("query of %d characters sent", utf8.RuneCountInString(q))
	}

	free := provider.SearchAPI{Vendor: "contextdev", URL: f.URL}
	if !free.Ready() {
		t.Fatal("Context.dev with no key isn't ready")
	}
	if pages, err := s.askSearchAPI(context.Background(), free, "latest Next.js release"); err != nil || len(pages) != 3 {
		t.Fatalf("keyless pages %+v, %v", pages, err)
	}
	if got := last(); got.auth != "" || got.line != "POST /v1/web/search application/json" {
		t.Fatalf("keyless asked %q auth=%q", got.line, got.auth)
	}

	for _, c := range []struct {
		name   string
		api    provider.SearchAPI
		status int
		retry  string
		body   string
		said   string
		why    string
	}{
		{"wrong key", a, 401, "", `{"message":"Endpoint not found ` + key + `","error_code":"NOT_FOUND"}`,
			"the API key is wrong or was removed (Endpoint not found", "turned away"},
		{"key off", a, 401, "", `{"message":"API key disabled","error_code":"DISABLED"}`,
			"the API key is turned off (API key disabled)", "turned away"},
		{"keyless refused", free, 401, "", string(keyless),
			"Keyless requests cannot use formats.screenshot. Create a free API key at https://context.dev/dashboard", "turned away"},
		{"out of credit", a, 402, "", `{"message":"Not enough credits","error_code":"USAGE_EXCEEDED"}`,
			"Not enough credits", "out of credit"},
		{"rate limited", a, 429, "30", `{"message":"Too many requests","error_code":"RATE_LIMITED"}`,
			"Too many requests", "rate limited"},
		{"invalid request", a, 400, "", `{"error_code":"INPUT_VALIDATION_ERROR","message":[{"code":"too_big","path":["query"],"message":"Too big: expected string to have <=500 characters"}]}`,
			"query: Too big: expected string to have <=500 characters", ""},
	} {
		mu.Lock()
		status, reply, retry = c.status, []byte(c.body), c.retry
		mu.Unlock()
		_, err := s.askSearchAPI(context.Background(), c.api, "q")
		if err == nil || !strings.Contains(err.Error(), c.said) || strings.Contains(err.Error(), key) {
			t.Fatalf("%s: %v", c.name, err)
		}
		if c.api.Key == "" && strings.Contains(err.Error(), "API key is") {
			t.Fatalf("%s blames a key it wasn't sent: %v", c.name, err)
		}
		var r searchRefused
		if refused := errors.As(err, &r); refused != (c.why != "") || refused && (r.status != c.status || r.retryAfter != c.retry) {
			t.Fatalf("%s: %#v", c.name, err)
		}
		if c.why != "" {
			if _, why := searchRestFor("contextdev", r.status, r.retryAfter, time.Now()); why != c.why {
				t.Errorf("%s rests as %q", c.name, why)
			}
		}
	}
	v, found := provider.SearchVendorOf("contextdev")
	if !found || v.Name != "Context.dev" || v.Base != "https://api.context.dev" || !v.KeyOptional ||
		v.KeysURL != "https://www.context.dev/dashboard/api-keys" || !slices.Equal(v.Paths, []string{"/v1/web/search"}) {
		t.Errorf("vendor %+v", v)
	}
}
