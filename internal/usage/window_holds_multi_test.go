package usage

import (
	"encoding/json"
	"testing"
	"time"

	"github.com/yetone/magpie/internal/provider"
	"github.com/yetone/magpie/internal/sessions"
)

func agyPoolWindows(used5h, used7d float64, reset5h, reset7d time.Time) []provider.QuotaWindow {
	return []provider.QuotaWindow{
		{Name: "Gemini 3.8 Flash", Model: "gemini-3.8-flash", Family: "Gemini", Pool: "Gemini", Used: used5h, ResetsAt: &reset5h},
		{Name: "Claude Sonnet 4.6", Model: "claude-sonnet-4-6", Family: "Claude", Pool: "Claude & GPT", Used: 0, ResetsAt: &reset5h},
		{Name: "5 hours", Pool: "Gemini", Used: used5h, ResetsAt: &reset5h, Span: 5 * time.Hour},
		{Name: "7 days", Pool: "Gemini", Used: used7d, ResetsAt: &reset7d, Span: 7 * 24 * time.Hour},
		{Name: "5 hours", Pool: "Claude & GPT", Used: 0, ResetsAt: &reset5h, Span: 5 * time.Hour},
	}
}

func writeQuotaHistForTest(t *testing.T, now time.Time, hist map[string]map[string][]provider.QuotaPoint) {
	t.Helper()
	b, err := json.Marshal(hist)
	if err != nil {
		t.Fatal(err)
	}
	if err := provider.MergeQuotaHistory(b, now); err != nil {
		t.Fatal(err)
	}
}

// Reproduces the multi-account Antigravity screenshot scenario: 5 accounts,
// 2 of them with Gemini Used > 0 ("Gemini (2/5)"), zero prior switch timeline,
// only quota-history curves showing which account dropped during each period.
func TestWindowHoldsAttributesMultiAccountAgyByQuotaDrops(t *testing.T) {
	holdsHome(t)
	now := holdClock(t, time.Date(2026, 12, 12, 0, 35, 0, 0, time.UTC))
	// Seed an older gateway entry so s.firstOwn predates both windows.
	Append(Record{Time: now.Add(-14 * 24 * time.Hour), Agent: "codex", Provider: "codex", ProviderAccount: "other@example.com", Model: "gpt-5.5", Input: 100, Output: 50, Status: 200})

	aStart5h := now.Add(-2 * time.Hour)                 // 22:35
	aReset5h := aStart5h.Add(5 * time.Hour)             // 03:35
	aStart7d := now.Add(-2 * time.Hour)                 // 22:35
	aReset7d := aStart7d.Add(7 * 24 * time.Hour)        // Dec 18 22:35
	bStart5h := now.Add(-2*time.Hour - 11*time.Minute)  // 22:24
	bReset5h := bStart5h.Add(5 * time.Hour)             // 03:24
	bStart7d := now.Add(-12*time.Hour - 11*time.Minute) // 12:24
	bReset7d := bStart7d.Add(7 * 24 * time.Hour)        // Dec 18 12:24

	aPollFlat := aStart5h.Add(15 * time.Minute) // 22:50: A still 100% before drop
	// Quota history:
	// - B drops during 12:24..22:35 (7d: 100 -> 50; 5h starts 22:24: 100 -> 90), stays flat 22:35..23:45, drops 23:45..00:35 (5h: 90 -> 60; 7d: 50 -> 40)
	// - A stays idle at 100% until 22:50, drops 22:50..23:45 (5h: 100 -> 20; 7d: 100 -> 80), stays flat 23:45..00:35
	writeQuotaHistForTest(t, now, map[string]map[string][]provider.QuotaPoint{
		"antigravity|a@gmail.com": {
			"Gemini · 5 hours": {
				{At: now.Add(-3 * time.Hour), Left: 100},
				{At: aPollFlat, Left: 100, Start: &aStart5h, ResetsAt: &aReset5h},
				{At: now.Add(-50 * time.Minute), Left: 20, Start: &aStart5h, ResetsAt: &aReset5h}, // 23:45
				{At: now, Left: 20, Start: &aStart5h, ResetsAt: &aReset5h},
			},
			"Gemini · 7 days": {
				{At: now.Add(-3 * time.Hour), Left: 100},
				{At: aPollFlat, Left: 100, Start: &aStart7d, ResetsAt: &aReset7d},
				{At: now.Add(-50 * time.Minute), Left: 80, Start: &aStart7d, ResetsAt: &aReset7d},
				{At: now, Left: 80, Start: &aStart7d, ResetsAt: &aReset7d},
			},
		},
		"antigravity|b@gmail.com": {
			"Gemini · 5 hours": {
				{At: bStart5h, Left: 100, Start: &bStart5h, ResetsAt: &bReset5h},
				{At: aStart5h, Left: 90, Start: &bStart5h, ResetsAt: &bReset5h},
				{At: now.Add(-50 * time.Minute), Left: 90, Start: &bStart5h, ResetsAt: &bReset5h},
				{At: now, Left: 60, Start: &bStart5h, ResetsAt: &bReset5h},
			},
			"Gemini · 7 days": {
				{At: bStart7d, Left: 100, Start: &bStart7d, ResetsAt: &bReset7d},
				{At: aStart5h, Left: 50, Start: &bStart7d, ResetsAt: &bReset7d},
				{At: now.Add(-50 * time.Minute), Left: 50, Start: &bStart7d, ResetsAt: &bReset7d},
				{At: now, Left: 40, Start: &bStart7d, ResetsAt: &bReset7d},
			},
		},
	})

	prevLogCalls := LogCalls
	LogCalls = func(since time.Time) []sessions.Call {
		return []sessions.Call{
			// Earlier B call inside B's 7d window (before B's 5h window started)
			{Time: now.Add(-6 * time.Hour), Agent: "agy", Model: "gemini-4-neon-xhigh", Tokens: sessions.Tokens{Input: 40000, Output: 10000}},
			// B call inside B's 5h window (22:24..22:35)
			{Time: now.Add(-2*time.Hour - 5*time.Minute), Agent: "agy", Model: "gemini-4-neon-xhigh", Tokens: sessions.Tokens{Input: 8000, Output: 2000}},
			// A call starting 15s before the 22:50 flat poll and finishing 20s after via Millis (22:50:20 -> lands in A's drop bracket)
			{Time: aPollFlat.Add(-15 * time.Second), Millis: 35000, Agent: "agy", Model: "gemini-4-neon-xhigh", Tokens: sessions.Tokens{Input: 30000, Output: 10000}},
			// Second A call well inside 22:50..23:45
			{Time: now.Add(-90 * time.Minute), Agent: "agy", Model: "gemini-4-neon-xhigh", Tokens: sessions.Tokens{Input: 30000, Output: 10000}},
			// B call inside 23:45..00:35
			{Time: now.Add(-20 * time.Minute), Agent: "agy", Model: "gemini-4-neon-xhigh", Tokens: sessions.Tokens{Input: 24000, Output: 6000}},
		}
	}
	t.Cleanup(func() { LogCalls = prevLogCalls })

	cards := []provider.SubscriptionQuota{
		{Provider: "antigravity", User: "a@gmail.com", ReadAt: &now, Windows: agyPoolWindows(80, 20, aReset5h, aReset7d)},
		{Provider: "antigravity", User: "b@gmail.com", ReadAt: &now, Windows: agyPoolWindows(40, 60, bReset5h, bReset7d)},
		{Provider: "antigravity", User: "idle1@gmail.com", ReadAt: &now, Windows: agyPoolWindows(0, 0, aReset5h, aReset7d)},
		{Provider: "antigravity", User: "idle2@gmail.com", ReadAt: &now, Windows: agyPoolWindows(0, 0, aReset5h, aReset7d)},
		{Provider: "antigravity", User: "idle3@gmail.com", ReadAt: &now, Windows: agyPoolWindows(0, 0, aReset5h, aReset7d)},
	}

	got := WithWindowHolds(cards, now)

	// Account A: both calls (40k via Millis boundary + 40k inside drop = 80k) attribute to A
	// -> 5h (80% used -> whole 100k), 7d (20% used -> whole 400k).
	a5h := got[0].Windows[2]
	if a5h.Routed == nil || a5h.Routed.DirectCalls != 2 || a5h.Routed.Tokens != 80000 || a5h.Holds == nil || a5h.Holds.Tokens != 100000 || a5h.HoldsWhy != "" {
		t.Fatalf("account A 5h: routed=%+v holds=%+v why=%q", a5h.Routed, a5h.Holds, a5h.HoldsWhy)
	}
	a7d := got[0].Windows[3]
	if a7d.Routed == nil || a7d.Routed.DirectCalls != 2 || a7d.Routed.Tokens != 80000 || a7d.Holds == nil || a7d.Holds.Tokens != 400000 || a7d.HoldsWhy != "" {
		t.Fatalf("account A 7d: routed=%+v holds=%+v why=%q", a7d.Routed, a7d.Holds, a7d.HoldsWhy)
	}

	// Account B: 5h gets 10k + 30k = 40k (40% used -> whole 100k); 7d gets 50k + 10k + 30k = 90k (60% used -> whole 150k).
	b5h := got[1].Windows[2]
	if b5h.Routed == nil || b5h.Routed.DirectCalls != 2 || b5h.Routed.Tokens != 40000 || b5h.Holds == nil || b5h.Holds.Tokens != 100000 || b5h.HoldsWhy != "" {
		t.Fatalf("account B 5h: routed=%+v holds=%+v why=%q", b5h.Routed, b5h.Holds, b5h.HoldsWhy)
	}
	b7d := got[1].Windows[3]
	if b7d.Routed == nil || b7d.Routed.DirectCalls != 3 || b7d.Routed.Tokens != 90000 || b7d.Holds == nil || b7d.Holds.Tokens != 150000 || b7d.HoldsWhy != "" {
		t.Fatalf("account B 7d: routed=%+v holds=%+v why=%q", b7d.Routed, b7d.Holds, b7d.HoldsWhy)
	}

	// Idle accounts stay clean with zero routed calls.
	if got[2].Windows[2].Routed != nil {
		t.Fatalf("idle account got routed calls: %+v", got[2].Windows[2].Routed)
	}
}

// Tests how the persisted agy keyring switch timeline interacts with quota
// drops across coarse polling gaps, simultaneous out-of-band use, pre-switch
// residual drops, and freshly switched tiny calls.
func TestWindowHoldsAgyTimelineDisambiguationAndGuards(t *testing.T) {
	holdsHome(t)
	now := holdClock(t, time.Date(2026, 12, 12, 12, 0, 0, 0, time.UTC))
	Append(Record{Time: now.Add(-10 * 24 * time.Hour), Agent: "codex", Provider: "codex", ProviderAccount: "other@example.com", Model: "gpt-5.5", Input: 100, Output: 50, Status: 200})

	start5h := now.Add(-3 * time.Hour) // 09:00
	reset5h := start5h.Add(5 * time.Hour)
	reset7d := start5h.Add(7 * 24 * time.Hour)

	// Switch from A -> B at 10:00.
	provider.NoteAgyActive("a@gmail.com", "b@gmail.com", now.Add(-2*time.Hour))

	// Polling intervals:
	// - [09:00, 10:30]: coarse gap spanning the 10:00 switch where BOTH A and B dropped
	//   -> timeline disambiguates 09:30 -> A and 10:15 -> B.
	// - [10:30, 11:00]: simultaneous out-of-band drop on BOTH A and B with NO switch inside
	//   -> 10:45 must NOT be guessed (dropped).
	// - [11:00, 11:30]: only A drops (older process still on A) while B stays flat
	//   -> ground-truth quota drop overrides timeline and attributes 11:15 -> A.
	// - [11:30, 12:00]: both A and B flat (tiny call on B before quota moves)
	//   -> confirmed timeline attributes 11:45 -> B.
	t0900 := now.Add(-3 * time.Hour)
	t1030 := now.Add(-90 * time.Minute)
	t1100 := now.Add(-60 * time.Minute)
	t1130 := now.Add(-30 * time.Minute)

	writeQuotaHistForTest(t, now, map[string]map[string][]provider.QuotaPoint{
		"antigravity|a@gmail.com": {
			"Gemini · 5 hours": {
				{At: t0900, Left: 100, Start: &start5h, ResetsAt: &reset5h},
				{At: t1030, Left: 80, Start: &start5h, ResetsAt: &reset5h},
				{At: t1100, Left: 70, Start: &start5h, ResetsAt: &reset5h},
				{At: t1130, Left: 50, Start: &start5h, ResetsAt: &reset5h},
				{At: now, Left: 50, Start: &start5h, ResetsAt: &reset5h},
			},
		},
		"antigravity|b@gmail.com": {
			"Gemini · 5 hours": {
				{At: t0900, Left: 100, Start: &start5h, ResetsAt: &reset5h},
				{At: t1030, Left: 80, Start: &start5h, ResetsAt: &reset5h},
				{At: t1100, Left: 60, Start: &start5h, ResetsAt: &reset5h},
				{At: t1130, Left: 60, Start: &start5h, ResetsAt: &reset5h},
				{At: now, Left: 60, Start: &start5h, ResetsAt: &reset5h},
			},
		},
	})

	prevLogCalls := LogCalls
	LogCalls = func(since time.Time) []sessions.Call {
		return []sessions.Call{
			{Time: now.Add(-150 * time.Minute), Agent: "agy", Model: "gemini-4-neon-xhigh", Tokens: sessions.Tokens{Input: 10000, Output: 0}}, // 09:30 -> A (coarse span before switch)
			{Time: now.Add(-105 * time.Minute), Agent: "agy", Model: "gemini-4-neon-xhigh", Tokens: sessions.Tokens{Input: 20000, Output: 0}}, // 10:15 -> B (coarse span after switch)
			{Time: now.Add(-75 * time.Minute), Agent: "agy", Model: "gemini-4-neon-xhigh", Tokens: sessions.Tokens{Input: 99999, Output: 0}},  // 10:45 -> ambiguous (both dropped, no switch)
			{Time: now.Add(-45 * time.Minute), Agent: "agy", Model: "gemini-4-neon-xhigh", Tokens: sessions.Tokens{Input: 15000, Output: 0}},  // 11:15 -> A (unique quota drop beats timeline)
			{Time: now.Add(-15 * time.Minute), Agent: "agy", Model: "gemini-4-neon-xhigh", Tokens: sessions.Tokens{Input: 5000, Output: 0}},   // 11:45 -> B (confirmed timeline, no drop)
		}
	}
	t.Cleanup(func() { LogCalls = prevLogCalls })

	cards := []provider.SubscriptionQuota{
		{Provider: "antigravity", User: "a@gmail.com", ReadAt: &now, Windows: agyPoolWindows(50, 10, reset5h, reset7d)},
		{Provider: "antigravity", User: "b@gmail.com", ReadAt: &now, Windows: agyPoolWindows(40, 10, reset5h, reset7d)},
	}

	got := WithWindowHolds(cards, now)

	// A gets 09:30 (10k) + 11:15 (15k) = 25k. [10:30, 11:00] had an unattributed
	// simultaneous out-of-band drop on both accounts (10% on A, 20% on B) with
	// only 2 attributed stretches, so outside-use detection withholds Holds.
	a5h := got[0].Windows[2]
	if a5h.Routed == nil || a5h.Routed.DirectCalls != 2 || a5h.Routed.Tokens != 25000 || a5h.Holds != nil || a5h.HoldsWhy != provider.HoldsOutside {
		t.Fatalf("account A 5h: routed=%+v holds=%+v why=%q, want 2 calls / 25000 tok / holds=nil why=%q", a5h.Routed, a5h.Holds, a5h.HoldsWhy, provider.HoldsOutside)
	}
	// B gets 10:15 (20k) + 11:45 (5k) = 25k; 10:45 (99999) must be excluded.
	b5h := got[1].Windows[2]
	if b5h.Routed == nil || b5h.Routed.DirectCalls != 2 || b5h.Routed.Tokens != 25000 || b5h.Holds != nil || b5h.HoldsWhy != provider.HoldsOutside {
		t.Fatalf("account B 5h: routed=%+v holds=%+v why=%q, want 2 calls / 25000 tok / holds=nil why=%q", b5h.Routed, b5h.Holds, b5h.HoldsWhy, provider.HoldsOutside)
	}
}

// Verifies that a direct-only user (zero gateway log) whose local agy session
// logs already existed before the current window began gets full-window Holds
// instead of failing with HoldsBeforeLog.
func TestWindowHoldsDirectOnlyLookbackCoversWindowStart(t *testing.T) {
	holdsHome(t)
	now := holdClock(t, time.Date(2026, 12, 12, 12, 0, 0, 0, time.UTC))

	start5h := now.Add(-2 * time.Hour)
	reset5h := start5h.Add(5 * time.Hour)
	reset7d := start5h.Add(7 * 24 * time.Hour)

	prevLogCalls := LogCalls
	LogCalls = func(since time.Time) []sessions.Call {
		all := []sessions.Call{
			// Yesterday's session proves local agy logs predate start5h.
			{Time: start5h.Add(-6 * time.Hour), Agent: "agy", Model: "gemini-4-neon-xhigh", Tokens: sessions.Tokens{Input: 5000, Output: 1000}},
			// Current window call.
			{Time: start5h.Add(10 * time.Minute), Agent: "agy", Model: "gemini-4-neon-xhigh", Tokens: sessions.Tokens{Input: 20000, Output: 5000}},
		}
		var out []sessions.Call
		for _, c := range all {
			if !c.Time.Before(since) {
				out = append(out, c)
			}
		}
		return out
	}
	t.Cleanup(func() { LogCalls = prevLogCalls })

	cards := []provider.SubscriptionQuota{
		{Provider: "antigravity", User: "solo@gmail.com", ReadAt: &now, Windows: agyPoolWindows(25, 10, reset5h, reset7d)},
	}

	got := WithWindowHolds(cards, now)
	w5 := got[0].Windows[2]
	if w5.Holds == nil || w5.Holds.Tokens != 100000 || w5.HoldsWhy != "" {
		t.Fatalf("direct-only 5h: routed=%+v holds=%+v why=%q, want whole 100000", w5.Routed, w5.Holds, w5.HoldsWhy)
	}
}

// Regression test for idle (ResetsAt==nil, Left==100) -> active transition
// where the vendor rounds Start slightly before the last idle poll: observed
// window start must stay at prev.At rather than jumping to p.At (which would
// discard every call between prev.At and p.At).
func TestWindowHoldsIdleToActiveRoundedStartKeepsCalls(t *testing.T) {
	holdsHome(t)
	now := holdClock(t, time.Date(2026, 12, 12, 0, 35, 0, 0, time.UTC))
	Append(Record{Time: now.Add(-14 * 24 * time.Hour), Agent: "codex", Provider: "codex", ProviderAccount: "other@example.com", Model: "gpt-5.5", Input: 100, Output: 50, Status: 200})

	start5h := now.Add(-2 * time.Hour)    // 22:35:00
	reset5h := start5h.Add(5 * time.Hour) // 03:35:00
	reset7d := start5h.Add(7 * 24 * time.Hour)
	idlePoll := start5h.Add(30 * time.Second) // 22:35:30 (slightly after rounded Start)
	dropPoll := now.Add(-30 * time.Minute)    // 00:05:00

	writeQuotaHistForTest(t, now, map[string]map[string][]provider.QuotaPoint{
		"antigravity|a@gmail.com": {
			"Gemini · 5 hours": {
				{At: idlePoll, Left: 100},
				{At: dropPoll, Left: 20, Start: &start5h, ResetsAt: &reset5h},
				{At: now, Left: 20, Start: &start5h, ResetsAt: &reset5h},
			},
		},
	})

	prevLogCalls := LogCalls
	LogCalls = func(since time.Time) []sessions.Call {
		return []sessions.Call{
			{Time: start5h.Add(2 * time.Minute), Agent: "agy", Model: "gemini-4-neon-xhigh", Tokens: sessions.Tokens{Input: 32000, Output: 8000}},
		}
	}
	t.Cleanup(func() { LogCalls = prevLogCalls })

	cards := []provider.SubscriptionQuota{
		{Provider: "antigravity", User: "a@gmail.com", ReadAt: &now, Windows: agyPoolWindows(80, 20, reset5h, reset7d)},
	}
	got := WithWindowHolds(cards, now)
	w5 := got[0].Windows[2]
	if w5.Routed == nil || w5.Routed.DirectCalls != 1 || w5.Holds == nil || w5.Holds.Tokens != 50000 || w5.HoldsWhy != "" {
		t.Fatalf("idle->active rounded start 5h: routed=%+v holds=%+v why=%q, want 1 call / whole 50000", w5.Routed, w5.Holds, w5.HoldsWhy)
	}
}
