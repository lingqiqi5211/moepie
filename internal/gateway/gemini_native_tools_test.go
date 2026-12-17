package gateway

import (
	"encoding/json"
	"net/http/httptest"
	"strings"
	"testing"

	"github.com/tidwall/gjson"
	"github.com/yetone/magpie/internal/provider"
)

// A Gemini client's own Google tools reach a Gemini API as it sent them,
// in either spelling; a request asked for one body is translated, and was
// built again without them (daoche_wuzui on X).
func TestGeminiClientKeepsGoogleTools(t *testing.T) {
	const model = "gemini-3-pro"
	fresh(t)
	rec, err := genUpstream(t, model)
	if err != nil {
		t.Fatal(err)
	}
	code, body := post(t, "/v1beta/models/relay/"+model+":generateContent",
		`{"contents":[{"role":"user","parts":[{"text":"see https://www.uefa.com/euro2024/"}]}],"tools":[{"url_context":{}},{"codeExecution":{}}]}`)
	if code != 200 || !strings.Contains(body, "hello") {
		t.Fatalf("generateContent: %d %s", code, body)
	}
	got, n := rec.last()
	if n != 1 {
		t.Fatalf("the relay was asked %d times", n)
	}
	if tools := gjson.GetBytes(got.body, "tools").Raw; !sameConfig(tools, `[{"urlContext":{}},{"codeExecution":{}}]`) {
		t.Errorf("tools %s in %s", tools, got.body)
	}
}

// The same tools in a Chat request, as Gemini's OpenAI-shaped clients send
// them, by name or by type: googleSearch is the web search, the others are
// kept for Gemini, and none goes on as a function with no name.
func TestChatGoogleTools(t *testing.T) {
	r, err := readChat([]byte(`{"model":"m","messages":[{"role":"user","content":"hi"}],"tools":[
		{"googleSearch":{}},{"type":"url_context"},{"code_execution":{}},{"type":"function","function":{"name":"bash","parameters":{"type":"object"}}}]}`), false)
	if err != nil {
		t.Fatal(err)
	}
	if !r.WebSearch {
		t.Error("googleSearch isn't a web search")
	}
	got, _ := json.Marshal(r.GoogleTools)
	if string(got) != `[{"urlContext":{}},{"codeExecution":{}}]` {
		t.Errorf("GoogleTools %s", got)
	}
	var names []string
	for _, tl := range r.Tools {
		names = append(names, tl.Name)
	}
	if strings.Join(names, ",") != "bash" {
		t.Errorf("tools %q", names)
	}
}

// Code Assist (Gemini CLI, Antigravity) sends a Gemini model the client's
// Google tools with googleSearch, never a Claude model on the same
// account, and never beside function declarations, which Google refuses.
func TestCodeAssistSendsGoogleTools(t *testing.T) {
	r := &Request{WebSearch: true, GoogleTools: []json.RawMessage{json.RawMessage(`{"urlContext":{}}`), json.RawMessage(`{"codeExecution":{}}`)},
		Messages: []Message{{Role: "user", Parts: []Part{{Kind: Text, Text: "hi"}}}}}
	tools := func(model string, r *Request) string {
		return gjson.GetBytes(buildCodeAssist(r, model, "antigravity"), "request.tools").Raw
	}
	if got := tools("gemini-3.8-flash", r); got != `[{"googleSearch":{}},{"urlContext":{}},{"codeExecution":{}}]` {
		t.Errorf("gemini: %s", got)
	}
	noSearch := *r
	noSearch.WebSearch = false
	if got := tools("gemini-3.8-flash", &noSearch); got != `[{"urlContext":{}},{"codeExecution":{}}]` {
		t.Errorf("gemini without search: %s", got)
	}
	if got := tools("claude-sonnet-4-6", &noSearch); got != "" {
		t.Errorf("claude: %s", got)
	}
	fns := *r
	fns.Tools = []Tool{{Name: "bash"}}
	if got := tools("gemini-3.8-flash", &fns); strings.Contains(got, "urlContext") || !strings.Contains(got, "functionDeclarations") {
		t.Errorf("beside functions: %s", got)
	}
}

// Code Gemini ran and what it printed reach the client as text; they were
// dropped.
func TestCodeAssistDecodesRanCode(t *testing.T) {
	var text strings.Builder
	d := &codeAssistDecoder{}
	for _, line := range []string{
		`{"response":{"candidates":[{"content":{"role":"model","parts":[{"executableCode":{"language":"PYTHON","code":"print(6*7)\n"}}]}}]}}`,
		`{"response":{"candidates":[{"content":{"role":"model","parts":[{"codeExecutionResult":{"outcome":"OUTCOME_OK","output":"42\n"}}]}}]}}`,
		`{"response":{"candidates":[{"content":{"role":"model","parts":[{"text":"It is 42."}]},"finishReason":"STOP"}]}}`,
	} {
		d.decode(line, func(ev Event) {
			if ev.Kind == KText {
				text.WriteString(ev.Text)
			}
		})
	}
	if got := text.String(); !strings.Contains(got, "```python\nprint(6*7)\n```") || !strings.Contains(got, "```\n42\n```") || !strings.HasSuffix(got, "It is 42.") {
		t.Errorf("text %q", got)
	}
}

// A search in a stream reaches a Gemini client as groundingMetadata.
func TestGeminiStreamGrounding(t *testing.T) {
	g := grounding([]Part{{Kind: Text, Text: "x"}, {Kind: Search, Text: "a; b", Hits: []Hit{{URL: "https://a.example/", Title: "A"}, {URL: "https://a.example/"}, {URL: "https://b.example/"}}}})
	b, _ := json.Marshal(g)
	if string(b) != `{"groundingChunks":[{"web":{"title":"A","uri":"https://a.example/"}},{"web":{"title":"https://b.example/","uri":"https://b.example/"}}],"webSearchQueries":["a","b"]}` {
		t.Errorf("grounding %s", b)
	}
	if grounding([]Part{{Kind: Text, Text: "x"}}) != nil {
		t.Error("grounding without a search")
	}
	// and it is what the encoder and the whole reply carry
	rec := httptest.NewRecorder()
	e := encoder(provider.Gemini, &sseWriter{w: rec}, &Request{Model: "m", Stream: true})
	for _, ev := range []Event{{Kind: KStart}, {Kind: KText, Text: "x"}, {Kind: KSearch, Text: "a", Hits: []Hit{{URL: "https://a.example/", Title: "A"}}}} {
		e.event(ev)
	}
	e.finish()
	const want = `"groundingMetadata":{"groundingChunks":[{"web":{"title":"A","uri":"https://a.example/"}}],"webSearchQueries":["a"]}`
	if !strings.Contains(rec.Body.String(), want) {
		t.Errorf("stream %s", rec.Body.String())
	}
	if whole := renderGemini(Result{Parts: []Part{{Kind: Text, Text: "x"}, {Kind: Search, Text: "a", Hits: []Hit{{URL: "https://a.example/", Title: "A"}}}}}, "m"); !strings.Contains(string(whole), want) {
		t.Errorf("whole %s", whole)
	}
}
