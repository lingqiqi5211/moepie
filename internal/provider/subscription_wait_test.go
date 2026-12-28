package provider

import (
	"context"
	"testing"
	"time"
)

// A refresh the user asked for that outlasts the page's wait answers the
// cards last read, not none: every account's card went from the Usage page
// until the read landed.
func TestSubscriptionUsageKeepsCardsWhenTheWaitRunsOut(t *testing.T) {
	claudeUsageCards(t, "Current session: 40% used", nil)
	c := &subscriptionUsageCache
	c.Lock()
	oldAt, oldData, oldAsked := c.at, c.data, c.asked
	c.at, c.asked = time.Now(), false
	c.data = []SubscriptionQuota{{Provider: "claude", Name: "Claude Code", User: "a@example.com", Windows: []QuotaWindow{{Name: "5 hours", Used: 12}}}}
	c.Unlock()
	running, release := blockClaudeUsage(t)
	t.Cleanup(func() {
		for SubscriptionUsageReading() {
			time.Sleep(time.Millisecond)
		}
		c.Lock()
		c.at, c.data, c.asked = oldAt, oldData, oldAsked
		c.Unlock()
	})
	defer close(release)
	AskClaudeUsage()
	ctx, cancel := context.WithCancel(context.Background())
	got := make(chan []SubscriptionQuota, 1)
	go func() { got <- SubscriptionUsage(ctx) }()
	waitRunning(t, running)
	cancel() // the page's wait is over, the read is not
	qs := <-got
	if len(qs) != 1 || qs[0].User != "a@example.com" || len(qs[0].Windows) != 1 || qs[0].Windows[0].Used != 12 {
		t.Fatalf("cards while the read is still out: %+v", qs)
	}
	if !SubscriptionUsageReading() {
		t.Fatal("the page isn't told to ask again")
	}
}
