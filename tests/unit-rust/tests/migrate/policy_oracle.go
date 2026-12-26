// Build in a disposable copy of 0.1.17. Run only through policy_diff.rs.
package main

import (
	"context"
	"encoding/json"
	"errors"
	"github.com/yetone/magpie/internal/access"
	"github.com/yetone/magpie/internal/gateway"
	"github.com/yetone/magpie/internal/netproxy"
	"github.com/yetone/magpie/internal/oidc"
	"github.com/yetone/magpie/internal/provider"
	"github.com/yetone/magpie/internal/settings"
	"github.com/yetone/magpie/internal/usage"
	"net"
	"net/http"
	"os"
	"path/filepath"
	"time"
)

// Observe Go's real proxy selection without DNS or a socket. Even a URL
// with an unsupported scheme may parse, but it must never dial the origin.
func direct(proxy, host string) bool {
	if proxy == "" {
		return false // Never consult platform proxy settings in this probe.
	}
	origin := errors.New("origin")
	transport := http.Transport{Proxy: netproxy.Func, DialContext: func(_ context.Context, _, address string) (net.Conn, error) {
		if address == host+":443" {
			return nil, origin
		}
		return nil, errors.New("proxy")
	}}
	req, err := http.NewRequest("GET", "https://"+host+"/", nil)
	if err != nil {
		panic(err)
	}
	_, err = transport.RoundTrip(req)
	return errors.Is(err, origin)
}

func main() {
	root := os.Getenv("T18_ROOT")
	if !filepath.IsAbs(root) || filepath.Dir(provider.Path()) != root || filepath.Dir(access.Path()) != root || os.Getenv("HOME") != filepath.Join(filepath.Dir(root), "home") {
		panic("wrong synthetic directory")
	}
	for _, name := range []string{"settings.json", "providers.json", "caller-keys.json"} {
		if _, err := os.Stat(filepath.Join(root, name)); err != nil {
			panic(err)
		}
	}
	access.Now = func() time.Time { return time.Date(2026, 1, 2, 0, 0, 0, 0, time.UTC) }
	_, mirrorError := access.Check("synthetic-mirror")
	if os.Getenv("T18_MIRROR_ONLY") == "1" {
		json.NewEncoder(os.Stdout).Encode(mirrorError == nil)
		return
	}
	s := settings.Load()
	g, members, ok := provider.FindGroup("group/main")
	if !ok {
		panic("missing main")
	}
	paths := [][]string{}
	for _, m := range members {
		paths = append(paths, m.Path)
	}
	keys := []any{}
	for _, secret := range []string{"synthetic-owner", "synthetic-child", "synthetic-expired", "synthetic-off", "synthetic-other"} {
		who, err := access.Check(secret)
		if err != nil {
			keys = append(keys, false)
			continue
		}
		keys = append(keys, []any{who.KeyID, who.Default, who.Browser, who.Issues, who.Quotas, who.Allows("east/a"), who.Allows("east/b"), who.Allows("west/m"), who.AllowsAccount("east", "f554c0039f"), who.AllowsAccount("east", "other"), len(who.Limits())})
	}
	groups := []any{}
	_, bare := provider.GroupFor("Code")
	for _, id := range []string{"auto-shared", "auto-hidden", "pattern", "fast-code", "deep-code"} {
		_, ms, found := provider.FindGroup("group/" + id)
		ids := []string{}
		for _, m := range ms {
			ids = append(ids, m.Path[0])
		}
		groups = append(groups, []any{found, ids})
	}
	rules, err := oidc.List()
	if err != nil {
		panic(err)
	}
	at := access.Now()
	q := provider.RuleRequest{At: at, Images: true, Agent: "codex"}
	json.NewEncoder(os.Stdout).Encode(map[string]any{
		"paths": paths, "extra": groups, "bare": bare, "direct": []bool{direct(s.Proxy, "192.0.2.1"), direct(s.Proxy, "192.168.1.2")}, "visible": usage.ProbeT18(),
		"group": []any{g.Routing, g.FirstTokenOr(), g.Waits() / time.Second, g.Sinks(), g.Weights["group/sub"], g.Rules[0].Use, g.Rules[0].Images, g.Rules[0].Matches(q), g.Rules[1].Pauses(q.Agent, "", at)},
		"keys":  keys, "mirror": mirrorError == nil, "oidc": rules, "guard": gateway.ProbeT18(),
		"settings": []any{settings.SavedAddr(), s.LAN, append([]string{}, s.AllowIPs...), append([]string{}, s.CORSOrigins...), s.Proxy, s.RetryAfterCap, s.RefusalRetries, s.ClassifyWait() / time.Second, s.MemberModel, s.NoLoopGuard, s.BusyLoad, append([]string{}, s.Fallback...), s.HiddenModels, s.ModelIDs, s.GroupFirstToken, s.GroupPatience, s.GroupSink},
	})
}
