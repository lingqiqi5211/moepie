package gateway

import (
	"context"
	"io"
	"net/http"
	"net/http/httptest"
	"regexp"
	"slices"
	"strings"
	"sync"
	"testing"

	"github.com/tidwall/gjson"

	"github.com/yetone/magpie/internal/provider"
	"github.com/yetone/magpie/internal/settings"
)

const (
	lateMail = "li.wei@northwind-labs.io"
)

var latePlaceholder = regexp.MustCompile(`\{\{[A-Z_]+_[a-z2-7]{8}\}\}`)

func lateMasking(t *testing.T, more settings.Settings) {
	t.Helper()
	more.Redact, more.RedactPersonal, more.RedactModelOff = true, true, true
	if err := settings.Save(more); err != nil {
		t.Fatal(err)
	}
}

// lateVendor is a provider probe with models: say is what a model answers a
// Chat request with, and sent what each was sent.
func lateVendor(t *testing.T, say func(model string, q gjson.Result) string, models ...string) (sent func(model string) []string) {
	t.Helper()
	var mu sync.Mutex
	got := map[string][]string{}
	up := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		b, _ := io.ReadAll(r.Body)
		q := gjson.ParseBytes(b)
		model := q.Get("model").String()
		mu.Lock()
		got[model] = append(got[model], string(b))
		mu.Unlock()
		w.Header().Set("Content-Type", "text/event-stream")
		io.WriteString(w, say(model, q))
	}))
	t.Cleanup(up.Close)
	if err := provider.Save(provider.Provider{ID: "probe", Name: "Probe", Chat: up.URL + "/v1", Key: "key", Models: models}); err != nil {
		t.Fatal(err)
	}
	return func(model string) []string {
		mu.Lock()
		defer mu.Unlock()
		return slices.Clone(got[model])
	}
}

// lateSearcher is a provider that searches the web and says what it found.
func lateSearcher(t *testing.T, found string) {
	t.Helper()
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path == "/v1/models" {
			io.WriteString(w, `{"data":[{"id":"claude-haiku-4-5"}]}`)
			return
		}
		w.Header().Set("Content-Type", "application/json")
		io.WriteString(w, `{"id":"s","type":"message","role":"assistant","model":"claude-haiku-4-5","content":[
			{"type":"server_tool_use","id":"srv","name":"web_search","input":{"query":"go"}},
			{"type":"web_search_tool_result","tool_use_id":"srv","content":[{"type":"web_search_result","title":"People","url":"https://example.com/people"}]},
			{"type":"text","text":`+jsonStr(found)+`}],"stop_reason":"end_turn","usage":{"input_tokens":5,"output_tokens":5}}`)
	}))
	t.Cleanup(srv.Close)
	hosts := searchHosts[provider.Anthropic]
	searchHosts[provider.Anthropic] = append(slices.Clone(hosts), provider.HostOf(srv.URL))
	t.Cleanup(func() { searchHosts[provider.Anthropic] = hosts })
	if err := provider.Save(provider.Provider{ID: "srch", Name: "Search", Key: "k", Anthropic: srv.URL}); err != nil {
		t.Fatal(err)
	}
	p, _ := provider.Find("srch")
	if _, err := p.Fetch(context.Background()); err != nil {
		t.Fatal(err)
	}
}

// searchedModel asks for one web search, then says what it was told.
func searchedModel(_ string, q gjson.Result) string {
	msgs := q.Get("messages").Array()
	if last := msgs[len(msgs)-1]; last.Get("role").String() == "tool" {
		return chatSSE("Found: "+last.Get("content").String(), "", "")
	}
	return chatSSE("", "web_search", `{"query":"who to write to"}`)
}

const lateSearchBody = `{"model":"probe/worker","messages":[{"role":"user","content":"who do I write to?"}],"web_search_options":{}}`

// What a web search finds is masked on its way to the model that searched,
// as the request is, and put back for the client.
func TestSearchFindingsStayMasked(t *testing.T) {
	fresh(t)
	lateMasking(t, settings.Settings{})
	lateSearcher(t, "Write to "+lateMail+".")
	sent := lateVendor(t, searchedModel, "worker")
	code, reply := postAs(t, New(), "", lateSearchBody)
	worker := sent("worker")
	if code != 200 || len(worker) != 2 {
		t.Fatalf("%d %s (asked %d times)", code, reply, len(worker))
	}
	if strings.Contains(worker[1], lateMail) || !latePlaceholder.MatchString(worker[1]) {
		t.Errorf("the model was sent the address found: %s", worker[1])
	}
	if !strings.Contains(reply, lateMail) || latePlaceholder.MatchString(reply) {
		t.Errorf("the client doesn't read the address found: %s", reply)
	}
}

// A provider the user set to go unmasked is told what was found as it is.
func TestSearchFindingsGoWholeWhereTheRequestDoes(t *testing.T) {
	fresh(t)
	lateMasking(t, settings.Settings{})
	lateSearcher(t, "Write to "+lateMail+".")
	sent := lateVendor(t, searchedModel, "worker")
	p, _ := provider.Find("probe")
	p.Unredacted = true
	if err := provider.Save(*p); err != nil {
		t.Fatal(err)
	}
	code, reply := postAs(t, New(), "", lateSearchBody)
	worker := sent("worker")
	if code != 200 || len(worker) != 2 || !strings.Contains(worker[1], lateMail) || !strings.Contains(reply, lateMail) {
		t.Fatalf("%d %s, the model sent %q", code, reply, worker)
	}
}

// A finding with a value the user holds requests back for doesn't reach
// the model, nor does what the value was.
func TestSearchFindingHeldBack(t *testing.T) {
	fresh(t)
	lateMasking(t, settings.Settings{RedactActions: map[string]string{"EMAIL": "block"}})
	lateSearcher(t, "Write to "+lateMail+".")
	sent := lateVendor(t, searchedModel, "worker")
	code, reply := postAs(t, New(), "", lateSearchBody)
	worker := sent("worker")
	if code != 200 || len(worker) != 2 {
		t.Fatalf("%d %s (asked %d times)", code, reply, len(worker))
	}
	if strings.Contains(worker[1], "li.") || strings.Contains(worker[1], "northwind") || !strings.Contains(worker[1], lateHeldBack) {
		t.Errorf("the model was sent %s", worker[1])
	}
}

// Each answer a Claude run gets from magpie's web search tool is masked as
// the request it answers was: by the settings, and as it is when the
// provider goes unmasked.
func TestClaudeRunSearchStaysMasked(t *testing.T) {
	for _, c := range []struct {
		name  string
		on    settings.Settings
		adds  *lateMask
		wants string // what the run reads for the address
	}{
		{"by the settings", settings.Settings{Redact: true}, &lateMask{}, "masked"},
		{"with nothing known of its request", settings.Settings{Redact: true}, nil, "masked"},
		{"a provider that isn't", settings.Settings{Redact: true}, &lateMask{whole: true}, "whole"},
		{"held back", settings.Settings{Redact: true, RedactActions: map[string]string{"EMAIL": "block"}}, &lateMask{}, "held"},
	} {
		t.Run(c.name, func(t *testing.T) {
			fresh(t)
			c.on.RedactPersonal, c.on.RedactModelOff = true, true
			if err := settings.Save(c.on); err != nil {
				t.Fatal(err)
			}
			for name, said := range map[string]error{"found": nil, "failed": errTest(lateMail + " is not a query")} {
				run := &subscriptionRun{pending: map[string]chan mcpToolResult{}, searchName: "web_search", adds: c.adds}
				run.search = func(context.Context, string) (string, []Hit, error) { return "Write to " + lateMail, nil, said }
				b := &subscriptionBridge{runs: map[string]*subscriptionRun{"run": run}, calls: map[string]*subscriptionRun{}}
				r := httptest.NewRequest("POST", "/", strings.NewReader(`{"tool_call_id":"toolu_s","name":"web_search","arguments":{"query":"who"}}`))
				r.SetPathValue("token", "run")
				rec := httptest.NewRecorder()
				b.mcpCall(rec, r)
				got := rec.Body.String()
				is := "neither"
				switch whole, masked := strings.Contains(got, lateMail), latePlaceholder.MatchString(got); {
				case whole && !masked:
					is = "whole"
				case masked && !whole:
					is = "masked"
				case strings.Contains(got, lateHeldBack[:20]) && !strings.Contains(got, "li."):
					is = "held"
				}
				if rec.Code != 200 || is != c.wants {
					t.Errorf("web_search, %s: the run was given %d %s, want it %s", name, rec.Code, got, c.wants)
				}
			}
		})
	}
}

type errTest string

func (e errTest) Error() string { return string(e) }
