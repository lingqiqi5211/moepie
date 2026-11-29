package provider

// Per-account proxy/switch mode for subscription pools (currently Antigravity):
// the channel's SwitchOnly sets the default ("switch" when on, "proxy" when
// off), and each account may override it via AccountModes[lower(user)] to
// "proxy" (participates in gateway reverse-proxy routing) or "switch" (switch
// accounts only, never called by the gateway).

import (
	"fmt"
	"strings"
)

const (
	AccountModeProxy  = "proxy"
	AccountModeSwitch = "switch"
	// AccountModeDirect is kept as a backward-compatible alias for AccountModeSwitch.
	AccountModeDirect = "direct"
)

// AccountMode returns the explicit mode override set on user ("proxy",
// "switch", or "" when following the channel's SwitchOnly default).
func (p Provider) AccountMode(user string) string {
	switch p.AccountModes[accountKey(user)] {
	case AccountModeProxy:
		return AccountModeProxy
	case AccountModeSwitch, AccountModeDirect:
		return AccountModeSwitch
	}
	return ""
}

// EffectiveAccountMode returns the resolved mode ("proxy" or "switch") for
// user, applying any per-account override over the provider's SwitchOnly
// default.
func (p Provider) EffectiveAccountMode(user string) string {
	switch p.AccountModes[accountKey(user)] {
	case AccountModeProxy:
		return AccountModeProxy
	case AccountModeSwitch, AccountModeDirect:
		return AccountModeSwitch
	}
	if p.SwitchOnly {
		return AccountModeSwitch
	}
	return AccountModeProxy
}

// AccountServesProxy reports whether user is allowed to serve requests through
// magpie's reverse-proxy gateway and be assigned in routing / gateway keys.
func (p Provider) AccountServesProxy(user string) bool {
	if p.ID != "antigravity" || p.Account == nil || p.Account.Agent != "antigravity" {
		return true
	}
	return p.EffectiveAccountMode(user) == AccountModeProxy
}

// SetAccountMode sets a per-account mode override ("proxy", "switch", or ""
// to follow the channel default) on provider id.
func SetAccountMode(id, ref, mode string) error {
	mode = strings.ToLower(strings.TrimSpace(mode))
	switch mode {
	case "", "default":
		mode = ""
	case AccountModeProxy:
	case AccountModeSwitch, AccountModeDirect:
		mode = AccountModeSwitch
	default:
		return fmt.Errorf("account mode must be proxy, switch, or default, not %q", mode)
	}
	p, err := Find(id)
	if err != nil {
		return err
	}
	if p.Account == nil || p.Account.Agent != "antigravity" || p.ID != "antigravity" {
		return fmt.Errorf("%s does not support per-account proxy/switch mode", p.Name)
	}
	r, ok := p.accountRef(ref)
	if !ok {
		return fmt.Errorf("%s has no account %q", p.Name, ref)
	}
	k := accountKey(r)
	if p.AccountMode(r) == mode {
		return nil
	}
	m := map[string]string{}
	for u, v := range p.AccountModes {
		m[u] = v
	}
	if mode == "" {
		delete(m, k)
	} else {
		m[k] = mode
	}
	p.AccountModes = m
	return Save(*p)
}

func normalAccountModes(m map[string]string) map[string]string {
	var out map[string]string
	for u, v := range m {
		u = accountKey(u)
		v = strings.ToLower(strings.TrimSpace(v))
		if v == AccountModeDirect {
			v = AccountModeSwitch
		}
		if u == "" || (v != AccountModeProxy && v != AccountModeSwitch) {
			continue
		}
		if out == nil {
			out = map[string]string{}
		}
		out[u] = v
	}
	return out
}
