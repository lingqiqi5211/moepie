// Build in a disposable copy of 0.1.17. Run only through policy_diff.rs.
package main

import (
	"encoding/json"
	"github.com/yetone/magpie/internal/access"
	"github.com/yetone/magpie/internal/provider"
	"github.com/yetone/magpie/internal/settings"
	"os"
	"path/filepath"
	"time"
)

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
	json.NewEncoder(os.Stdout).Encode(map[string]any{"paths": paths, "group": []any{g.Routing, g.FirstTokenOr(), g.Waits() / time.Second, g.Sinks(), g.Weights["group/sub"], g.Rules[0].Use}, "keys": keys, "settings": []any{settings.SavedAddr(), s.LAN, s.AllowIPs, s.CORSOrigins, s.Proxy, s.RetryAfterCap, s.RefusalRetries, s.ClassifyWait() / time.Second, s.MemberModel, s.NoLoopGuard, s.BusyLoad, s.Fallback, s.HiddenModels, s.ModelIDs}})
}
