// Copy into the 0.1.17 internal/gateway test package. Only synthetic keys.
package gateway

import (
	"encoding/json"
	"flag"
	"math/rand"
	"os"
	"testing"
	"time"

	"github.com/yetone/magpie/internal/access"
	"github.com/yetone/magpie/internal/provider"
)

var accessSeed = flag.Int64("access-seed", 71, "access differential seed")
var accessOut = flag.String("access-out", "", "destination for synthetic cases")

func TestAccessOracle(t *testing.T) {
	fresh(t)
	out, err := os.OpenFile(*accessOut, os.O_WRONLY|os.O_CREATE|os.O_EXCL, 0600)
	if err != nil {
		t.Fatal(err)
	}
	defer out.Close()
	encode := json.NewEncoder(out)
	now := time.Unix(0, 0).UTC()
	old := access.Now
	defer func() { access.Now = old }()
	access.Now = func() time.Time { return now }
	rng := rand.New(rand.NewSource(*accessSeed))
	models := [][]string{nil, {"a/*"}, {"a/x", "b/z"}, {"group/inner"}, {"group/outer"}, {"group/*"}, {"b/*-mini"}, {"a/*", "b/*"}, {"group/inner", "b/z"}}
	accounts := [][]string{nil, {"a/one"}, {"a/two"}, {"a/one", "a/two"}, {"b/main"}, {"a/two", "b/main"}}
	for i := 0; i < 500; i++ {
		key := func(id string) access.Key {
			k := access.Key{
				ID: id, Name: id, Secret: "synthetic-" + id,
				Models: models[rng.Intn(len(models))], Accounts: accounts[rng.Intn(len(accounts))],
				Quotas: rng.Intn(2) == 0, Browser: rng.Intn(15) == 0, Off: rng.Intn(13) == 0,
			}
			if rng.Intn(10) == 0 {
				k.Expires = now
			}
			if rng.Intn(3) == 0 {
				k.Limit = &access.Limit{Period: "day", Tokens: 123}
			}
			return k
		}
		p, c := key("parent"), key("child")
		p.Issues = !p.Browser
		if rng.Intn(4) != 0 {
			c.Issuer = p.ID
		}
		if c.Expires.IsZero() {
			c.Expires = now.Add(time.Hour)
		}
		keys := []access.Key{p, c}
		if rng.Intn(20) == 0 {
			keys = keys[1:]
		}
		if err := access.Restore(keys); err != nil {
			t.Fatal(err)
		}
		for _, secret := range []string{p.Secret, c.Secret, "synthetic-unknown"} {
			w, err := access.Check(secret)
			row := map[string]any{"keys": keys, "secret": secret, "ok": err == nil}
			if err == nil {
				row["current"] = access.Current(w)
				row["limited"] = w.Limited()
				row["issuer"] = w.IssuerID()
				row["browser"] = w.Browser
				row["quotas"] = w.Quotas
				row["issues"] = w.Issues
				row["models"] = append([]string{}, w.Models...)
				g := provider.Group{ID: "outer"}
				ms := []provider.Member{
					{Provider: provider.Provider{ID: "a"}, Model: "x", Path: []string{"group/inner", "a/x"}},
					{Provider: provider.Provider{ID: "b"}, Model: "z", Path: []string{"b/z"}},
					{Provider: provider.Provider{ID: "b"}, Model: "vendor/chat-mini"},
				}
				row["group"] = groupAllowed(w, g, ms)
				var checks []map[string]any
				for _, m := range ms {
					for _, ref := range []string{"one", "TWO", "main", ""} {
						checks = append(checks, map[string]any{
							"provider": m.Provider.ID, "model": m.Model,
							"path": append([]string{}, m.Path...), "account": ref,
							"member": memberAllowed(w, m), "direct": modelAllowed(w, m.Provider, m.Model),
							"accountOK": w.AllowsAccount(m.Provider.ID, ref),
						})
					}
				}
				row["checks"] = checks
			}
			if err := encode.Encode(row); err != nil {
				t.Fatal(err)
			}
		}
	}
}
