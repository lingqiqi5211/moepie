package provider

// Per-account mode for subscription pools (currently Antigravity):
// the channel's DefaultMode (synced with SwitchOnly) sets the default
// ("proxy", "acp", or "switch"), and each account may override it via
// AccountModes[lower(user)] to:
//   - "proxy": participates in gateway reverse-proxy routing (built-in Code Assist HTTP)
//   - "acp": routes via local agy CLI / ACP through the agy-cli plugin (@magpie-community/opencode-agy-cli-auth)
//   - "switch": switch accounts only, never called by the gateway

import (
	"fmt"
	"strings"
)

const (
	AccountModeProxy  = "proxy"
	AccountModeACP    = "acp"
	AccountModeSwitch = "switch"
	// AccountModeDirect is kept as a backward-compatible alias for AccountModeSwitch.
	AccountModeDirect = "direct"
)

// ChannelAccountMode returns the provider's channel-wide default mode
// ("proxy", "acp", or "switch") for Antigravity accounts without an override.
func (p Provider) ChannelAccountMode() string {
	switch strings.ToLower(strings.TrimSpace(p.DefaultMode)) {
	case AccountModeProxy:
		return AccountModeProxy
	case AccountModeACP:
		return AccountModeACP
	case AccountModeSwitch, AccountModeDirect:
		return AccountModeSwitch
	}
	if p.SwitchOnly {
		return AccountModeSwitch
	}
	return AccountModeProxy
}

// AccountMode returns the explicit mode override set on user ("proxy",
// "acp", "switch", or "" when following the channel default).
func (p Provider) AccountMode(user string) string {
	switch strings.ToLower(strings.TrimSpace(p.AccountModes[accountKey(user)])) {
	case AccountModeProxy:
		return AccountModeProxy
	case AccountModeACP:
		return AccountModeACP
	case AccountModeSwitch, AccountModeDirect:
		return AccountModeSwitch
	}
	return ""
}

// EffectiveAccountMode returns the resolved mode ("proxy", "acp", or "switch")
// for user, applying any per-account override over the provider's channel default.
func (p Provider) EffectiveAccountMode(user string) string {
	if m := p.AccountMode(user); m != "" {
		return m
	}
	return p.ChannelAccountMode()
}

// AccountServesProxy reports whether user is allowed to serve requests through
// magpie's gateway (either built-in "proxy" or "acp" via agy-cli) and be
// assigned in routing / gateway keys. Only "switch" accounts stay local-only.
func (p Provider) AccountServesProxy(user string) bool {
	if p.ID != "antigravity" || p.Account == nil || p.Account.Agent != "antigravity" {
		return true
	}
	return p.EffectiveAccountMode(user) != AccountModeSwitch
}

// AccountUsesACP reports whether Antigravity account user is configured to
// route through local agy CLI / ACP (via the agy-cli plugin).
func (p Provider) AccountUsesACP(user string) bool {
	if p.ID != "antigravity" || p.Account == nil || p.Account.Agent != "antigravity" {
		return false
	}
	return p.EffectiveAccountMode(user) == AccountModeACP
}

// SetDefaultMode sets the channel-wide default mode ("proxy", "acp", or
// "switch") for Antigravity, keeping SwitchOnly synchronized. Selecting "acp"
// requires the agy-cli plugin (@magpie-community/opencode-agy-cli-auth).
func SetDefaultMode(id, mode string) error {
	mode = strings.ToLower(strings.TrimSpace(mode))
	switch mode {
	case AccountModeProxy:
	case AccountModeACP:
	case AccountModeSwitch, AccountModeDirect:
		mode = AccountModeSwitch
	default:
		return fmt.Errorf("default mode must be proxy, acp, or switch, not %q", mode)
	}
	p, err := Find(id)
	if err != nil {
		return err
	}
	if p.Account == nil || p.Account.Agent != "antigravity" || p.ID != "antigravity" {
		return fmt.Errorf("%s does not support proxy/acp/switch default mode", p.Name)
	}
	if mode == AccountModeACP && !AgyCLIPluginInstalled() {
		return ErrAgyCLIRequired
	}
	p.DefaultMode = mode
	p.SwitchOnly = mode == AccountModeSwitch
	return Save(*p)
}

// SetAccountMode sets a per-account mode override ("proxy", "acp", "switch",
// or "" to follow the channel default) on provider id. Selecting "acp"
// requires the agy-cli plugin (@magpie-community/opencode-agy-cli-auth).
func SetAccountMode(id, ref, mode string) error {
	mode = strings.ToLower(strings.TrimSpace(mode))
	switch mode {
	case "", "default":
		mode = ""
	case AccountModeProxy:
	case AccountModeACP:
	case AccountModeSwitch, AccountModeDirect:
		mode = AccountModeSwitch
	default:
		return fmt.Errorf("account mode must be proxy, acp, switch, or default, not %q", mode)
	}
	p, err := Find(id)
	if err != nil {
		return err
	}
	if p.Account == nil || p.Account.Agent != "antigravity" || p.ID != "antigravity" {
		return fmt.Errorf("%s does not support per-account proxy/acp/switch mode", p.Name)
	}
	r, ok := p.accountRef(ref)
	if !ok {
		return fmt.Errorf("%s has no account %q", p.Name, ref)
	}
	if mode == AccountModeACP && !AgyCLIPluginInstalled() {
		return ErrAgyCLIRequired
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

func normalDefaultMode(id, mode string, switchOnly bool) (string, bool) {
	if id != "antigravity" {
		return "", switchOnly
	}
	mode = strings.ToLower(strings.TrimSpace(mode))
	switch mode {
	case AccountModeProxy:
		return AccountModeProxy, false
	case AccountModeACP:
		return AccountModeACP, false
	case AccountModeSwitch, AccountModeDirect:
		return AccountModeSwitch, true
	default:
		if switchOnly {
			return AccountModeSwitch, true
		}
		return "", false
	}
}

func normalAccountModes(m map[string]string) map[string]string {
	var out map[string]string
	for u, v := range m {
		u = accountKey(u)
		v = strings.ToLower(strings.TrimSpace(v))
		if v == AccountModeDirect {
			v = AccountModeSwitch
		}
		if u == "" || (v != AccountModeProxy && v != AccountModeACP && v != AccountModeSwitch) {
			continue
		}
		if out == nil {
			out = map[string]string{}
		}
		out[u] = v
	}
	return out
}
