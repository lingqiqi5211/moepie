package usage

import (
	"encoding/json"
	"testing"
	"time"

	"github.com/yetone/magpie/internal/provider"
)

// sharedWeek is a week of an account, used up, of which magpie's calls made
// 30 points: each day two hours of them take 5 points (the seventh day's
// none), 10,000 tokens a point, and another person's evening 10 or more,
// both read as they go. cards is the account's, read at the last of them.
func sharedWeek(t *testing.T, now time.Time, user string) (cards []provider.SubscriptionQuota, points []provider.QuotaPoint, start time.Time) {
	t.Helper()
	start = now.Add(-7*24*time.Hour + 2*time.Hour)
	reset := start.Add(7 * 24 * time.Hour)
	left := 100.0
	read := func(at time.Time, fell float64) {
		left -= fell
		points = append(points, provider.QuotaPoint{At: at, Left: left, Start: &start, ResetsAt: &reset})
	}
	Append(Record{Time: start.Add(-time.Hour), Provider: "codex", ProviderAccount: user, Model: "gpt-5.5", Input: 1, Status: 200})
	read(start, 0)
	for day := range 7 {
		morning := start.Add(time.Duration(day)*24*time.Hour + 2*time.Hour)
		for i := range 5 {
			if day == 6 {
				break
			}
			at := morning.Add(time.Duration(i) * 20 * time.Minute)
			Append(Record{Time: at.Add(time.Minute), Millis: 60000, Provider: "codex", ProviderAccount: user, Model: "gpt-5.5", Input: 10000, Status: 200})
			read(at, 0)
			read(at.Add(5*time.Minute), 1)
		}
		evening := morning.Add(8 * time.Hour)
		read(evening, 0)
		for i := range 10 {
			read(evening.Add(time.Duration(i+1)*10*time.Minute), 1)
		}
	}
	at := points[len(points)-1].At
	cards = []provider.SubscriptionQuota{{Provider: "codex", User: user, ReadAt: &at, Windows: []provider.QuotaWindow{{Name: "7 days", Used: 100 - left, ResetsAt: &reset, Span: 7 * 24 * time.Hour}}}}
	return cards, points, start
}

func keepReadings(t *testing.T, user string, points []provider.QuotaPoint, now time.Time) []provider.QuotaHistory {
	t.Helper()
	b, _ := json.Marshal(map[string]map[string][]provider.QuotaPoint{"codex|" + user: {"7 days": points}})
	if err := provider.MergeQuotaHistory(b, now); err != nil {
		t.Fatal(err)
	}
	return []provider.QuotaHistory{{Provider: "codex", User: user, Lines: []provider.QuotaLine{{Name: "7 days", Points: points}}}}
}

// An account two people share, used up: the whole was told as what magpie
// alone had spent, since the share its vendor reads counts both. Each point
// of magpie's took 10,000 tokens, so the whole is a million, now and for the
// same week looked back at.
func TestWindowHoldsOfASharedAccount(t *testing.T) {
	holdsHome(t)
	now := time.Date(2026, 10, 14, 12, 0, 0, 0, time.UTC)
	cards, points, start := sharedWeek(t, now, "sample@example.com")
	hist := keepReadings(t, "sample@example.com", points, now)
	for name, got := range map[string][]provider.SubscriptionQuota{
		"current":    WithWindowHolds(cards, now),
		"historical": HistoricalWindowHolds(cards, hist, start, now),
	} {
		if len(got) != 1 {
			t.Fatalf("%s: %+v", name, got)
		}
		w := got[0].Windows[0]
		if w.Holds == nil {
			t.Errorf("%s: no whole, why %q", name, w.HoldsWhy)
			continue
		}
		if w.Holds.Tokens < 900000 || w.Holds.Tokens > 1100000 {
			t.Errorf("%s: a whole of %d tokens from %d of magpie's, want about 1000000", name, w.Holds.Tokens, w.Holds.Routed.Tokens)
		}
	}
}
