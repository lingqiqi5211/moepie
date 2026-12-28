package gateway

import (
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"

	"github.com/yetone/magpie/internal/catalog"
	"github.com/yetone/magpie/internal/provider"
	"github.com/yetone/magpie/internal/settings"
)

func askAt(t *testing.T, path, body string) (int, string) {
	t.Helper()
	rec := httptest.NewRecorder()
	req := httptest.NewRequest("POST", path, strings.NewReader(body))
	req.RemoteAddr = "127.0.0.1:5000"
	New().Handler().ServeHTTP(rec, req)
	return rec.Code, rec.Body.String()
}

// renamedOff is a relay whose model big-1 the user lists as "cheap" and
// whose list is what the vendor's endpoint gave. picks are the models
// ticked, by the vendor's ids, none for every one.
func renamedOff(t *testing.T, picks ...string) *keyed {
	t.Helper()
	fresh(t)
	v := &keyed{}
	up := httptest.NewServer(v)
	t.Cleanup(up.Close)
	var ms []catalog.Model
	for _, id := range []string{"big-1", "big-1@500k", "small-1"} {
		ms = append(ms, catalog.Model{ID: id, Context: 128000})
	}
	if err := catalog.SaveLive("relay", up.URL+"/v1", ms); err != nil {
		t.Fatal(err)
	}
	if err := provider.Save(provider.Provider{ID: "relay", Name: "Relay", Key: "k", Models: picks, Chat: up.URL + "/v1"}); err != nil {
		t.Fatal(err)
	}
	if _, _, err := provider.SetModelID("relay/big-1", "cheap"); err != nil {
		t.Fatal(err)
	}
	return v
}

// everyTalk are the routes that hold a conversation, asked for model.
func everyTalk(model string) []struct{ name, path, body string } {
	return []struct{ name, path, body string }{
		{"chat", "/v1/chat/completions", `{"model":"` + model + `","messages":[{"role":"user","content":"hi"}]}`},
		{"messages", "/v1/messages", `{"model":"` + model + `","max_tokens":10,"messages":[{"role":"user","content":"hi"}]}`},
		{"responses", "/v1/responses", `{"model":"` + model + `","input":"hi"}`},
		{"count_tokens", "/v1/messages/count_tokens", `{"model":"` + model + `","messages":[{"role":"user","content":"hi"}]}`},
		{"gemini", "/v1beta/models/" + model + ":generateContent", `{"contents":[{"role":"user","parts":[{"text":"hi"}]}]}`},
	}
}

// A model the user lists by an id of their own and disabled is refused by
// the vendor's id of it too, however that is spelled: the list of disabled
// models has the id it is listed by alone, and a request naming the
// vendor's went out.
func TestDisabledRenamedModelRefusedByItsOwnID(t *testing.T) {
	v := renamedOff(t)
	if err := provider.DisableModels("relay/cheap"); err != nil {
		t.Fatal(err)
	}
	for _, model := range []string{"relay/cheap", "relay/big-1", "relay/BIG-1", "relay/big-1[1m]"} {
		for _, c := range everyTalk(model) {
			code, body := askAt(t, c.path, c.body)
			if code != 403 || !strings.Contains(body, "is disabled in magpie") || len(v.tried) != 0 {
				t.Errorf("%s as %s: %d %.200s, tried %v", c.name, model, code, body, v.tried)
			}
			v.tried = nil
		}
	}
	// the rest of the relay's stays, and the model once it is enabled
	for _, model := range []string{"relay/small-1", "relay/big-1@500k"} {
		if code, body := askAt(t, "/v1/chat/completions", everyTalk(model)[0].body); code != 200 {
			t.Errorf("%s: %d %s", model, code, body)
		}
	}
	if _, err := provider.EnableModels("relay/cheap"); err != nil {
		t.Fatal(err)
	}
	if code, body := askAt(t, "/v1/chat/completions", everyTalk("relay/big-1")[0].body); code != 200 {
		t.Errorf("enabled again: %d %s", code, body)
	}
}

// The vendor's id given to another of its models is that model, not the
// disabled one it was the id of.
func TestDisabledRenamedModelLeavesTheIDsNewOwner(t *testing.T) {
	renamedOff(t)
	if _, _, err := provider.SetModelID("relay/big-1@500k", "big-1"); err != nil {
		t.Fatal(err)
	}
	if err := provider.DisableModels("relay/cheap"); err != nil {
		t.Fatal(err)
	}
	if code, body := askAt(t, "/v1/chat/completions", everyTalk("relay/big-1")[0].body); code != 200 {
		t.Errorf("relay/big-1 is big-1@500k now: %d %s", code, body)
	}
	if code, _ := askAt(t, "/v1/chat/completions", everyTalk("relay/cheap")[0].body); code != 403 {
		t.Errorf("relay/cheap: %d", code)
	}
}

// A group whose member is written by another of the model's ids doesn't
// reach it with the model disabled.
func TestDisabledModelNotReachedByAGroup(t *testing.T) {
	v := renamedOff(t)
	if err := provider.SaveGroup(provider.Group{ID: "g", Name: "G", Members: []string{"relay/big-1", "relay/small-1"}}); err != nil {
		t.Fatal(err)
	}
	if err := provider.DisableModels("relay/cheap", "relay/small-1"); err != nil {
		t.Fatal(err)
	}
	for _, c := range everyTalk("group/g") {
		code, body := askAt(t, c.path, c.body)
		if code < 400 || len(v.tried) != 0 {
			t.Errorf("%s: %d %.200s, tried %v", c.name, code, body, v.tried)
		}
		v.tried = nil
	}
}

// One of Codex's own models the user lists by an id of theirs and disabled
// is refused by OpenAI's, which Codex asks for it by.
func TestDisabledRenamedCodexModelRefused(t *testing.T) {
	up := codexSubagentSetup(t)
	listAs(t, "codex/mine", "gpt-6-astra")
	if err := provider.DisableModels("codex/mine"); err != nil {
		t.Fatal(err)
	}
	s := New()
	for model, want := range map[string]int{"gpt-6-astra": 403, "GPT-6-Astra": 403, "gpt-5.5": 200} {
		had := len(up.asked())
		rec := codexAsks(s, model, "", leadAsk)
		if asked := up.asked()[had:]; rec.Code != want || (want == 200) != (len(asked) == 1) {
			t.Errorf("%s: %d %.200s, ChatGPT asked for %v, want %d", model, rec.Code, rec.Body, asked, want)
		}
	}
}

// listAs has the user's settings list own, a provider's model, by ref.
func listAs(t *testing.T, ref, own string) {
	t.Helper()
	st := settings.Load()
	if st.ModelIDs == nil {
		st.ModelIDs = map[string]string{}
	}
	st.ModelIDs[ref] = own
	if err := settings.Save(st); err != nil {
		t.Fatal(err)
	}
}

// otherwise are the ways to write a relay's model id that name the same
// model to one vendor or another: Google's models/, Ollama's :latest, and a
// slash more, which a server cleans away.
func otherwise(id string) []string {
	return []string{"models/" + id, "MODELS/" + id, "/" + id, id + "/", id + ":latest", id + ":LATEST", "models/models/" + id, "models//" + id + ":latest"}
}

// A model turned off is off however a request writes its id, where the
// vendor reads the other spelling as the same model.
func TestDisabledModelRefusedByEverySpellingAVendorTakes(t *testing.T) {
	v := renamedOff(t)
	if err := provider.DisableModels("relay/cheap", "relay/small-1"); err != nil {
		t.Fatal(err)
	}
	var ids []string
	for _, id := range []string{"small-1", "cheap", "big-1"} {
		ids = append(ids, otherwise(id)...)
	}
	s := New()
	for _, id := range ids {
		for _, c := range everyTalk("relay/" + id) {
			code, body := askOf(s, c.path, c.body)
			// 307: the mux sends a Gemini path with // to its clean one
			if code < 400 && code != http.StatusTemporaryRedirect || len(v.tried) != 0 {
				t.Errorf("%s as relay/%s: %d %.200s, tried %v", c.name, id, code, body, v.tried)
			}
			v.tried = nil
		}
	}
}

// A provider that lists its models as models/x (Google's), or as x:latest
// (Ollama's), has one off by the bare id too.
func TestDisabledModelRefusedByItsBareID(t *testing.T) {
	fresh(t)
	v := &keyed{}
	up := httptest.NewServer(v)
	t.Cleanup(up.Close)
	var ms []catalog.Model
	for _, id := range []string{"models/gem-1", "models/gem-2", "llama9:latest", "llama8", "llama8:latest"} {
		ms = append(ms, catalog.Model{ID: id, Context: 128000})
	}
	if err := catalog.SaveLive("goog", up.URL+"/v1", ms); err != nil {
		t.Fatal(err)
	}
	if err := provider.Save(provider.Provider{ID: "goog", Name: "Goog", Key: "k", Chat: up.URL + "/v1"}); err != nil {
		t.Fatal(err)
	}
	if err := provider.DisableModels("goog/models/gem-1", "goog/llama9:latest", "goog/llama8:latest"); err != nil {
		t.Fatal(err)
	}
	s := New()
	for _, model := range []string{"goog/models/gem-1", "goog/gem-1", "goog/GEM-1", "goog//gem-1", "gem-1", "models/gem-1",
		"goog/llama9:latest", "goog/llama9", "goog/models/llama9", "goog/llama8:latest"} {
		for _, c := range everyTalk(model) {
			code, body := askOf(s, c.path, c.body)
			if code < 400 && code != http.StatusTemporaryRedirect || len(v.tried) != 0 {
				t.Errorf("%s as %s: %d %.200s, tried %v", c.name, model, code, body, v.tried)
			}
			v.tried = nil
		}
	}
	// what it lists beside them is a model of its own
	for _, model := range []string{"goog/models/gem-2", "goog/gem-2", "goog/llama8"} {
		if code, body := askOf(s, "/v1/chat/completions", everyTalk(model)[0].body); code != 200 {
			t.Errorf("%s: %d %s", model, code, body)
		}
	}
}

// askOf is askAt of one gateway.
func askOf(s *Server, path, body string) (int, string) {
	rec := httptest.NewRecorder()
	s.Handler().ServeHTTP(rec, httptest.NewRequest("POST", path, strings.NewReader(body)))
	return rec.Code, rec.Body.String()
}
