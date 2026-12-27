package gateway

import (
	"fmt"
	"net/http"
	"strings"
	"testing"

	"github.com/yetone/magpie/internal/provider"
)

const (
	// inactiveBody is what #10532's reporter was answered, byte for byte.
	inactiveBody = `{"error":{"code":"account_inactive","message":"account is not active","param":null,"type":"permission_error"}}`
)

// A 403 saying the account is not active rests that account alone and fails
// over to the next member in the group (#10532).
func TestInactiveAccountFailsOverAndRests(t *testing.T) {
	fresh(t)
	dead := &refusesKeys{status: 403, says: map[string]string{"ka": inactiveBody}}
	good := &refusesKeys{}
	serveOn(t, "a", "ka", []string{"m"}, dead)
	serveOn(t, "b", "kb", []string{"m"}, good)
	if err := provider.SaveGroup(provider.Group{Name: "Chain", Members: []string{"a/m", "b/m"}, Routing: provider.Ordered}); err != nil {
		t.Fatal(err)
	}
	s := New()
	for range 2 {
		if code, got := postAs(t, s, "", sayHi); code != http.StatusOK || !strings.Contains(got, "from kb") {
			t.Fatalf("failover: %d %s", code, got)
		}
	}
	if got := dead.asked(); len(got) != 1 {
		t.Fatalf("inactive account asked %v, want once", got)
	}
	if r, ok := restOf("a"); !ok || r.Why != failRestricted {
		t.Fatalf("inactive account rest = (%+v, %v), want failRestricted", r, ok)
	}
}

// Nothing else that isn't active is the account's, a body that says its
// credit, quota or rate is that whatever its code, and a 403 that says
// nothing of why is still one its mates' take back (plugins#243).
func TestOnlyTheAccountIsInactive(t *testing.T) {
	c := candidate{p: provider.Provider{ID: "bonus", Name: "Bonus"}, model: "m"}
	said := func(code, message string) string {
		return fmt.Sprintf(`{"error":{"code":%q,"message":%q,"type":"permission_error"}}`, code, message)
	}
	for _, x := range []struct {
		name   string
		status int
		body   string
		want   string
	}{
		{"the reporter's", 403, inactiveBody, failRestricted},
		{"at the top level", 403, `{"code":"ACCOUNT_INACTIVE","message":"no"}`, failRestricted},
		{"told by magpie", 403, `{"type":"error","error":{"type":"permission_error","message":"Bonus: account is not active (HTTP 403, account_inactive)"}}`, failRestricted},
		{"told by magpie, code alone", 403, `{"type":"error","error":{"type":"permission_error","message":"Bonus: Contact support. (HTTP 403, account_inactive, request id r1)"}}`, failRestricted},

		{"a model", 403, said("model_inactive", "model m is not active"), failOther},
		{"a key", 403, said("api_key_inactive", "API key is not active"), failOther},
		{"a project", 403, said("project_inactive", "project p is not active"), failOther},
		{"a service account", 403, said("forbidden", "service account is not active"), failOther},
		{"a longer sentence", 403, said("forbidden", "account is not active for model m"), failOther},
		{"the code in its words", 403, said("forbidden", `the tool said {"code":"account_inactive"}`), failOther},
		{"an account inactive in another field", 403, `{"error":{"message":"Forbidden","param":"account_inactive"}}`, failOther},
		{"Factory's, plugins#243", 403, `{"error":{"message":"Forbidden"}}`, failOther},
		{"OpenAI's billing", 403, said("billing_not_active", "Your account is not active, please check your billing details on our website."), ""},
		{"its credit", 403, said("account_inactive", "insufficient balance"), failCredit},
		{"its quota", 403, said("account_inactive", "You've hit your usage limit"), failQuota},
		{"its rate", 429, said("account_inactive", "Too many requests"), failRate},
		{"a server's fault", 500, inactiveBody, failOther},
	} {
		got := failureOf(c, x.status, []byte(x.body))
		if x.want == "" && got == failRestricted || x.want != "" && got != x.want {
			t.Errorf("%s: reads as %q, want %q", x.name, got, x.want)
		}
		if plain := plainForbidden(c, x.status, []byte(x.body)); plain != (x.status == 403 && got == failOther) {
			t.Errorf("%s: a plain 403 %v, read as %q", x.name, plain, got)
		}
	}
}
