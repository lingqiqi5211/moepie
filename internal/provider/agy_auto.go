package provider

import (
	"context"
	"log"
	"slices"
	"time"

	"github.com/yetone/magpie/internal/settings"
)

// Automatic pool-aware account switching for built-in Antigravity accounts
// in switch-only mode (!Provider.AccountServesProxy(user)), matching Codex
// and Claude Code's automatic relay behavior: no separate toggle required.
//
// Only accounts configured in switch-only mode (channel SwitchOnly or
// per-account AccountModeSwitch) participate; reverse-proxy pool accounts
// are untouched. When the active switch-only account is held, reaches a
// configured WindowCap, or spends a quota pool (Gemini Models, Claude and
// GPT models, etc.) past the subscription's spent share, magpie signs agy
// in to the first enabled switch-only spare with room in those pools.

// agyHasPoolSummaries reports whether q includes pool-level summary windows
// (Pool != "" with no per-model/family breakdown, from retrieveUserQuotaSummary).
func agyHasPoolSummaries(q SubscriptionQuota) bool {
	return slices.ContainsFunc(q.Windows, func(w QuotaWindow) bool {
		return w.Pool != "" && w.Model == "" && w.Family == "" && !w.Text
	})
}

// agyPoolsPast returns the quota pools of q at or past share at now, and
// whether q is spent outright (held, at a configured cap, or a whole-account
// window past share). Supports both pool-summary windows (w.Pool) and
// per-model/family fallback windows when summaries aren't available.
func agyPoolsPast(q SubscriptionQuota, share float64, caps WindowCaps, now time.Time) (pools []string, all bool) {
	whole := q
	whole.Windows = slices.DeleteFunc(slices.Clone(q.Windows), func(w QuotaWindow) bool {
		return w.Pool != "" || w.Model != "" || w.Family != ""
	})
	if q.Held || capReached(q, caps, now) || usedPast(whole, share, now) {
		return nil, true
	}
	useSummaries := agyHasPoolSummaries(q)
	for _, w := range q.Windows {
		if w.Text || w.Used < share || resetPassed(w, now) {
			continue
		}
		var group string
		if useSummaries {
			if w.Pool == "" || w.Model != "" || w.Family != "" {
				continue
			}
			group = w.Pool
		} else {
			group = firstNonEmpty(w.Pool, w.Family, w.Model)
			if group == "" {
				continue
			}
		}
		if !slices.Contains(pools, group) {
			pools = append(pools, group)
		}
	}
	return pools, false
}

// agyHasRoom reports whether q has room below share in every spent pool of
// pools (or outright when pools is empty, i.e. whole account was spent).
func agyHasRoom(q SubscriptionQuota, pools []string, share float64, caps WindowCaps, now time.Time) bool {
	if q.Error != "" {
		return false
	}
	past, all := agyPoolsPast(q, share, caps, now)
	if all {
		return false
	}
	if len(pools) == 0 {
		return true
	}
	useSummaries := agyHasPoolSummaries(q)
	for _, pool := range pools {
		if slices.Contains(past, pool) {
			return false
		}
		hasGroup := slices.ContainsFunc(q.Windows, func(w QuotaWindow) bool {
			if w.Text {
				return false
			}
			if useSummaries {
				return w.Pool == pool && w.Model == "" && w.Family == ""
			}
			return firstNonEmpty(w.Pool, w.Family, w.Model) == pool
		})
		if !hasGroup {
			return false
		}
	}
	return true
}

// nextAntigravitySwitchLogin returns the switch-mode Antigravity account agy
// should move from and to when from is spent, or ok=false when agy should
// stay. Proxy-mode accounts are never considered.
func nextAntigravitySwitchLogin(ctx context.Context) (from, to string, ok bool) {
	if settings.AccountDiscoveryOff() || leftAlone("antigravity") {
		return "", "", false
	}
	p, err := Find("antigravity")
	if err != nil || p.Account == nil || p.Account.Agent != "antigravity" || p.keepsLogin() {
		return "", "", false
	}
	var spares []string
	for _, l := range Logins("antigravity") {
		if p.AccountServesProxy(l.User) || l.Lapsed != "" || l.Token {
			continue
		}
		switch {
		case l.Active && !l.Paused:
			from = l.User
		case !l.Active && l.On && !l.Paused:
			spares = append(spares, l.User)
		}
	}
	if from == "" || len(spares) == 0 {
		return "", "", false
	}
	share, _ := loginSwitching("antigravity")
	now := time.Now()
	q, known := someLoginUsage(ctx, "antigravity", from)[from]
	if !known || q.Error != "" {
		return "", "", false
	}
	pools, all := agyPoolsPast(q, share, AccountCapsOf("antigravity", from), now)
	if !all && len(pools) == 0 {
		return "", "", false
	}
	u := someLoginUsage(ctx, "antigravity", spares...)
	for _, user := range spares {
		if sq, known := u[user]; known && agyHasRoom(sq, pools, share, AccountCapsOf("antigravity", user), now) {
			return from, user, true
		}
	}
	return "", "", false
}

// SwitchAntigravityWhenSpent signs agy in to the next switch-mode Antigravity
// account with room when the active switch-mode account is spent, returning
// the account switched to ("" if it stayed).
func SwitchAntigravityWhenSpent(ctx context.Context) (to string, err error) {
	from, to, ok := nextAntigravitySwitchLogin(ctx)
	if !ok {
		return "", nil
	}
	if err := switchAntigravityAgyKeyring(to); err != nil {
		return "", err
	}
	servedMoved()
	share, _ := loginSwitching("antigravity")
	log.Printf("agy: %s has used %g%% or more of its allowance; signed agy in to %s", from, share, to)
	return to, nil
}

// KeepAntigravityOnAnAccountWithRoom checks the active switch-mode Antigravity
// account every loginSwitchEvery and automatically relays agy to the next
// switch-mode account with room when spent.
func KeepAntigravityOnAnAccountWithRoom(ctx context.Context) {
	t := time.NewTimer(firstSignInLook)
	defer t.Stop()
	for {
		select {
		case <-ctx.Done():
			return
		case <-t.C:
		}
		c, cancel := context.WithTimeout(ctx, time.Minute)
		if _, err := SwitchAntigravityWhenSpent(c); err != nil {
			log.Printf("agy: auto-switch failed: %v", err)
		}
		cancel()
		t.Reset(loginSwitchEvery)
	}
}
