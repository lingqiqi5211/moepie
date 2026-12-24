package provider

import (
	"context"
	"runtime"
	"strings"
	"testing"
	"time"
)

// The menu bar reads the cards while Codex is switched to its next account:
// the switch holds loginsMu and empties the cards' cache, and the cards
// asked for the accounts, which wait for loginsMu, with that cache locked.
// Neither ended, and the gateway held every request till it was restarted.
func TestSubscriptionUsageLeavesItsCacheToASwitch(t *testing.T) {
	isolateRefreshes(t)
	c := &subscriptionUsageCache
	c.Lock()
	// Antigravity's card is the one filtered by the models magpie offers,
	// which reads every provider
	c.data, c.at = []SubscriptionQuota{{Provider: "antigravity", User: "me@example.com", Windows: []QuotaWindow{}}}, time.Now()
	c.Unlock()

	loginsMu.Lock()
	Changed()
	loginsSeenAt.Store(0) // a look at the sign-ins is due
	read := make(chan int, 1)
	go func() { read <- len(SubscriptionUsage(context.Background())) }()
	waiting := func() bool {
		buf := make([]byte, 1<<20)
		for _, g := range strings.Split(string(buf[:runtime.Stack(buf, true)]), "\n\n") {
			if strings.Contains(g, "provider.SubscriptionUsage(") && strings.Contains(g, "provider.rememberLogins(") {
				return true
			}
		}
		return false
	}
	for end := time.Now().Add(10 * time.Second); !waiting(); time.Sleep(time.Millisecond) {
		if time.Now().After(end) {
			loginsMu.Unlock()
			t.Fatal("the cards never waited for the sign-ins")
		}
	}

	emptied := make(chan struct{})
	go func() { forgetAccountCaches(); close(emptied) }() // as switchSavedLogin does
	select {
	case <-emptied:
	case <-time.After(5 * time.Second):
		t.Error("the switch waits for the cards, which wait for the switch")
	}
	loginsMu.Unlock()
	<-emptied
	if n := <-read; n != 1 {
		t.Errorf("read %d cards, want the 1 read before the switch", n)
	}
}
