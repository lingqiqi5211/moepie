package provider

import (
	"net"
	"net/url"
	"strings"
)

// OnThisDevice is whether sync keeps p on this computer: neither sent out
// nor replaced or removed by another computer's copy of its id.
func (p Provider) OnThisDevice() bool {
	if p.ThisDevice {
		return true
	}
	return !p.SyncLocal && p.OnLoopback()
}

// OnLoopback is whether every URL p is reached at is on this computer's
// loopback (localhost, 127.0.0.0/8, ::1, or 0.0.0.0), with at least one set.
func (p Provider) OnLoopback() bool {
	n := 0
	for _, raw := range []string{p.Chat, p.Responses, p.Anthropic, p.Gemini, p.Decide} {
		raw = strings.TrimSpace(raw)
		if raw == "" {
			continue
		}
		if !loopbackURL(raw) {
			return false
		}
		n++
	}
	return n > 0
}

func loopbackURL(raw string) bool {
	if !strings.Contains(raw, "://") {
		raw = "http://" + raw
	}
	u, err := url.Parse(raw)
	if err != nil {
		return false
	}
	h := strings.TrimSuffix(strings.ToLower(u.Hostname()), ".")
	if h == "localhost" || strings.HasSuffix(h, ".localhost") {
		return true
	}
	ip := net.ParseIP(h)
	return ip != nil && (ip.IsLoopback() || ip.IsUnspecified())
}

// KeptHere is the ids of the providers sync keeps on this computer
// (OnThisDevice).
func KeptHere() ([]string, error) {
	f, err := read()
	if err != nil {
		return nil, err
	}
	var out []string
	for _, p := range f.Providers {
		if p.OnThisDevice() {
			out = append(out, p.ID)
		}
	}
	return out, nil
}
