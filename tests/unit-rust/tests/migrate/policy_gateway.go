// Copy this file to internal/gateway/t18_probe.go in the disposable Go tree.
package gateway

import "net/netip"

// Synthetic hosts have no non-loopback addresses. Never inspect host interfaces.
func ProbeT18() []bool {
	previous := ownAddr
	ownAddr = func(netip.Addr) bool { return false }
	defer func() { ownAddr = previous }()
	return []bool{
		AllowedFrom(netip.MustParseAddr("192.0.2.7")),
		AllowedFrom(netip.MustParseAddr("198.51.100.1")),
		corsAllowed("https://a.invalid"), corsAllowed("https://b.invalid"),
	}
}
