package gateway

import (
	"bytes"
	"io"
	"net/http"
	"net/http/httptest"
	"slices"
	"strings"
	"testing"

	"github.com/yetone/magpie/internal/plugin"
	"github.com/yetone/magpie/internal/provider"
)

func anthropicOKResponse(req *http.Request, text string) *http.Response {
	body := sse(
		`event: message_start`,
		`data: {"type":"message_start","message":{"id":"msg_acp","type":"message","role":"assistant","model":"gemini-3.8-flash","content":[],"stop_reason":null,"usage":{"input_tokens":8,"output_tokens":0}}}`,
		`event: content_block_start`,
		`data: {"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}`,
		`event: content_block_delta`,
		`data: {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"`+text+`"}}`,
		`event: content_block_stop`,
		`data: {"type":"content_block_stop","index":0}`,
		`event: message_delta`,
		`data: {"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":4}}`,
		`event: message_stop`,
		`data: {"type":"message_stop"}`,
	)
	return &http.Response{
		StatusCode: http.StatusOK,
		Status:     "200 OK",
		Header:     http.Header{"Content-Type": []string{"text/event-stream"}},
		Body:       io.NopCloser(bytes.NewBufferString(body)),
		Request:    req,
	}
}

// Antigravity ACP-mode accounts route through the agy-cli plugin transport
// (Anthropic Messages on plugin://agy-cli), never hitting Code Assist HTTP;
// proxy-mode accounts still use Code Assist HTTP; switch-mode accounts are
// never called by the gateway.
func TestAntigravityACPModeRoutesViaPluginAndMixesCleanly(t *testing.T) {
	var codeAssistAsked []string
	s, _ := antigravityGroupFor(t, []string{"acp@example.com", "proxy@example.com", "switch@example.com"}, "gemini-3.8-flash", func(w http.ResponseWriter, r *http.Request) {
		who := strings.TrimPrefix(r.Header.Get("Authorization"), "Bearer ")
		codeAssistAsked = append(codeAssistAsked, who)
		w.Header().Set("Content-Type", "text/event-stream")
		io.WriteString(w, sse(`data: {"response":{"candidates":[{"content":{"role":"model","parts":[{"text":"from codeassist"}]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":10,"candidatesTokenCount":3}}}`))
	})

	var acpAsked []string
	var acpURLs []string
	acpFail := false
	pp := plugin.Provider{
		ID:         provider.AgyCLIID,
		Name:       "Antigravity (agy CLI)",
		Importable: true,
		Models:     []plugin.Model{{ID: "gemini-3.8-flash", NPM: "@ai-sdk/anthropic"}},
	}
	t.Cleanup(provider.AgyCLIForTest(&pp, func(p plugin.Provider, key string, req *http.Request) (*http.Response, error) {
		acpAsked = append(acpAsked, key)
		acpURLs = append(acpURLs, req.URL.String())
		if acpFail {
			return &http.Response{
				StatusCode: http.StatusForbidden,
				Status:     "403 Forbidden",
				Header:     http.Header{"Content-Type": []string{"application/json"}},
				Body:       io.NopCloser(strings.NewReader(`{"type":"error","error":{"type":"permission_error","message":"agy bridge: Google has disabled this account's access to Antigravity for violating the Terms of Service (HTTP 403: \"This service has been disabled in this account for violation of Terms of Service\")."}}`)),
				Request:    req,
			}, nil
		}
		return anthropicOKResponse(req, "from agy-acp"), nil
	}, map[string]string{"acp@example.com": "agy-cli"}))

	if err := provider.SetAccountMode("antigravity", "acp@example.com", provider.AccountModeACP); err != nil {
		t.Fatal(err)
	}
	if err := provider.SetAccountMode("antigravity", "proxy@example.com", provider.AccountModeProxy); err != nil {
		t.Fatal(err)
	}
	if err := provider.SetAccountMode("antigravity", "switch@example.com", provider.AccountModeSwitch); err != nil {
		t.Fatal(err)
	}

	post := func() (int, string) {
		rec := httptest.NewRecorder()
		s.Handler().ServeHTTP(rec, httptest.NewRequest("POST", "/v1/chat/completions", strings.NewReader(`{"model":"antigravity/gemini-3.8-flash","stream":false,"messages":[{"role":"user","content":"hi"}]}`)))
		return rec.Code, rec.Body.String()
	}

	// 1. First turn goes to acp@example.com via agy-cli plugin transport, NOT Code Assist HTTP.
	if code, out := post(); code != 200 || !strings.Contains(out, "from agy-acp") {
		t.Fatalf("acp turn: %d %s", code, out)
	}
	if !slices.Equal(acpAsked, []string{"agy-cli"}) || len(codeAssistAsked) != 0 {
		t.Fatalf("expected agy-cli only: acp=%v codeAssist=%v", acpAsked, codeAssistAsked)
	}
	if len(acpURLs) != 1 || !strings.HasPrefix(acpURLs[0], "plugin://agy-cli/") {
		t.Fatalf("acp URL = %v, want plugin://agy-cli/...", acpURLs)
	}

	// 2. When acp@example.com gets Google 403 ToS suspended, it rests as restricted and fails over to proxy@example.com; switch@example.com is never touched.
	acpFail = true
	if code, out := post(); code != 200 || !strings.Contains(out, "from codeassist") {
		t.Fatalf("failover turn: %d %s", code, out)
	}
	if !slices.Equal(codeAssistAsked, []string{"proxy@example.com"}) {
		t.Fatalf("codeAssistAsked = %v, want [proxy@example.com]", codeAssistAsked)
	}
	if r, ok := restOf("antigravity@acp@example.com"); !ok || r.Why != failRestricted {
		t.Fatalf("suspended ACP account rest = %+v (%v), want failRestricted", r, ok)
	}
}

// If the agy-cli plugin is removed or disabled after ACP mode was enabled,
// an ACP-mode account MUST fail cleanly with 503 naming the plugin and NEVER
// silently fall back to built-in Code Assist HTTP.
func TestAntigravityACPModeNeverSilentlyFallsBackToCodeAssist(t *testing.T) {
	codeAssistCalls := 0
	s, _ := antigravityGroupFor(t, []string{"acp@example.com"}, "gemini-3.8-flash", func(w http.ResponseWriter, r *http.Request) {
		codeAssistCalls++
		w.Header().Set("Content-Type", "text/event-stream")
		io.WriteString(w, sse(`data: {"response":{"candidates":[{"content":{"role":"model","parts":[{"text":"should not happen"}]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":10,"candidatesTokenCount":3}}}`))
	})

	// Enable ACP while plugin is present.
	pp := plugin.Provider{ID: provider.AgyCLIID, Name: "Antigravity (agy CLI)", Importable: true}
	restore := provider.AgyCLIForTest(&pp, nil, map[string]string{"acp@example.com": "agy-cli"})
	if err := provider.SetDefaultMode("antigravity", provider.AccountModeACP); err != nil {
		restore()
		t.Fatal(err)
	}
	restore()

	// Now simulate the agy-cli plugin being uninstalled/disabled.
	t.Cleanup(provider.AgyCLIForTest(nil, nil, nil))

	rec := httptest.NewRecorder()
	s.Handler().ServeHTTP(rec, httptest.NewRequest("POST", "/v1/chat/completions", strings.NewReader(`{"model":"antigravity/gemini-3.8-flash","stream":false,"messages":[{"role":"user","content":"hi"}]}`)))
	if rec.Code != http.StatusNotImplemented || !strings.Contains(rec.Body.String(), provider.AgyCLIPackage) {
		t.Fatalf("missing plugin response: %d %s", rec.Code, rec.Body.String())
	}
	if codeAssistCalls != 0 {
		t.Fatalf("ACP account silently fell back to Code Assist HTTP (%d calls)!", codeAssistCalls)
	}
}
