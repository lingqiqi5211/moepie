package provider

import (
	"encoding/json"
	"testing"
	"time"

	"github.com/yetone/magpie/internal/testenv"
)

func histCard(user string, used5h float64, reset5h time.Time, usedWeek float64, resetWeek time.Time) SubscriptionQuota {
	return SubscriptionQuota{Provider: "codex", Name: "Codex", User: user, Windows: []QuotaWindow{
		{Name: "5 hours", Used: used5h, ResetsAt: &reset5h},
		{Name: "Weekly", Used: usedWeek, ResetsAt: &resetWeek, Span: 7 * 24 * time.Hour},
		{Name: "Opus", Used: 1, Family: "Claude"},
		{Name: "Reviews", Unlimited: true},
	}}
}

func lineOf(t *testing.T, hs []QuotaHistory, user, name string) []QuotaPoint {
	t.Helper()
	for _, h := range hs {
		if h.User != user {
			continue
		}
		for _, l := range h.Lines {
			if l.Name == name {
				return l.Points
			}
		}
	}
	t.Fatalf("no %s line for %s in %+v", name, user, hs)
	return nil
}

// TestQuotaHistoryRecords: each reading of an account's windows is a point
// of the percent left, with when its window began and starts again; a
// window of a family, an unlimited one, a failed reading and one kept from
// before aren't kept; readings a minute apart within five are one point,
// and a run of the same figure its first and last (#651).
func TestQuotaHistoryRecords(t *testing.T) {
	testenv.SetHome(t, t.TempDir())
	t.Setenv("XDG_CONFIG_HOME", t.TempDir())
	t0 := time.Date(2026, 10, 3, 8, 0, 0, 0, time.UTC)
	r5, rw := t0.Add(3*time.Hour), t0.Add(4*24*time.Hour)
	at := func(m int) time.Time { return t0.Add(time.Duration(m) * time.Minute) }

	noteQuotaHistory([]SubscriptionQuota{histCard("A@x.com", 10, r5, 40, rw)}, at(0))
	noteQuotaHistory([]SubscriptionQuota{histCard("A@x.com", 12, r5, 40, rw)}, at(1)) // within 5 min of the first: one more point
	noteQuotaHistory([]SubscriptionQuota{histCard("A@x.com", 13, r5, 40, rw)}, at(2)) // moves it
	noteQuotaHistory([]SubscriptionQuota{histCard("A@x.com", 20, r5, 40, rw)}, at(10))
	noteQuotaHistory([]SubscriptionQuota{histCard("A@x.com", 20, r5, 40, rw)}, at(20)) // the same: the run's end moves
	noteQuotaHistory([]SubscriptionQuota{histCard("A@x.com", 20, r5, 40, rw)}, at(30))
	bad := histCard("A@x.com", 90, r5, 90, rw)
	bad.Error = "401"
	stale := histCard("A@x.com", 90, r5, 90, rw)
	stale.AsOf = &t0
	noteQuotaHistory([]SubscriptionQuota{bad, stale}, at(40))

	hs := QuotaHistories(t0.Add(-time.Hour), "", "")
	if len(hs) != 1 || hs[0].Provider != "codex" || hs[0].User != "a@x.com" || len(hs[0].Lines) != 2 {
		t.Fatalf("histories = %+v", hs)
	}
	five := lineOf(t, hs, "a@x.com", "5 hours")
	want := []struct {
		m    int
		left float64
	}{{0, 90}, {2, 87}, {10, 80}, {30, 80}}
	if len(five) != len(want) {
		t.Fatalf("5 hours points = %+v", five)
	}
	for i, w := range want {
		if !five[i].At.Equal(at(w.m)) || five[i].Left != w.left {
			t.Errorf("point %d = %v %v, want %v %v", i, five[i].At, five[i].Left, at(w.m), w.left)
		}
	}
	if five[0].ResetsAt == nil || !five[0].ResetsAt.Equal(r5) || five[0].Start == nil || !five[0].Start.Equal(r5.Add(-5*time.Hour)) {
		t.Errorf("5 hours window = %v .. %v", five[0].Start, five[0].ResetsAt)
	}
	week := lineOf(t, hs, "a@x.com", "Weekly")
	if len(week) != 2 || week[0].Left != 60 || !week[0].Start.Equal(rw.Add(-7*24*time.Hour)) {
		t.Errorf("weekly = %+v", week)
	}
}

// TestQuotaHistoryCycles: a window started again is a new cycle, never
// folded into the one before, a rolling window's reset moving with the
// clock isn't one, and points older than 45 days go.
func TestQuotaHistoryCycles(t *testing.T) {
	testenv.SetHome(t, t.TempDir())
	t.Setenv("XDG_CONFIG_HOME", t.TempDir())
	t0 := time.Date(2026, 8, 1, 0, 0, 0, 0, time.UTC)
	week := t0.Add(7 * 24 * time.Hour)
	card := func(used float64, r5 time.Time) []SubscriptionQuota {
		return []SubscriptionQuota{histCard("", used, r5, 0, week)}
	}
	// a flat run, then the 5-hour window starts again at the same figure
	noteQuotaHistory(card(30, t0.Add(time.Hour)), t0)
	noteQuotaHistory(card(30, t0.Add(time.Hour)), t0.Add(20*time.Minute))
	noteQuotaHistory(card(30, t0.Add(time.Hour)), t0.Add(50*time.Minute))
	noteQuotaHistory(card(30, t0.Add(6*time.Hour)), t0.Add(70*time.Minute))
	noteQuotaHistory(card(30, t0.Add(6*time.Hour)), t0.Add(90*time.Minute))
	pts := lineOf(t, QuotaHistories(time.Time{}, "codex", ""), "", "5 hours")
	if len(pts) != 4 || !pts[1].At.Equal(t0.Add(50*time.Minute)) || !pts[2].At.Equal(t0.Add(70*time.Minute)) {
		t.Fatalf("cycles folded: %+v", pts)
	}
	if !newCycle(pts[1], pts[2]) || newCycle(pts[0], pts[1]) {
		t.Errorf("newCycle wrong at the reset")
	}
	// a rolling window: its reset 5 hours from each reading
	a := QuotaPoint{At: t0, ResetsAt: new(t0.Add(5 * time.Hour))}
	b := QuotaPoint{At: t0.Add(30 * time.Minute), ResetsAt: new(t0.Add(5*time.Hour + 30*time.Minute))}
	if newCycle(a, b) {
		t.Error("a rolling window's reset moving with the clock read as a new cycle")
	}

	// 46 days on, the old points go
	later := t0.Add(46 * 24 * time.Hour)
	noteQuotaHistory([]SubscriptionQuota{histCard("", 5, later.Add(time.Hour), 0, later.Add(24*time.Hour))}, later)
	pts = lineOf(t, QuotaHistories(time.Time{}, "", ""), "", "5 hours")
	if len(pts) != 1 || !pts[0].At.Equal(later) {
		t.Errorf("after 46 days: %+v", pts)
	}
}

// A refill can leave the deadline alone, advance it or bring it forward.
// Preserve both readings even when they are too close for normal sampling.
func TestQuotaHistoryUnscheduledResets(t *testing.T) {
	at := time.Date(2026, 10, 1, 0, 0, 0, 0, time.UTC)
	reset := at.Add(7 * 24 * time.Hour)
	a := QuotaPoint{At: at, Left: 20, ResetsAt: &reset}
	for _, tc := range []struct {
		name       string
		gap, moved time.Duration
		left       float64
		want       bool
	}{
		{"refill with unchanged deadline", time.Minute, 0, 100, true},
		{"refill with rounded deadline", 10 * time.Minute, time.Minute, 100, true},
		{"manual restart", time.Minute, 24 * time.Hour, 100, true},
		{"official earlier restart", time.Minute, -24 * time.Hour, 100, true},
		{"ordinary reset", 7 * 24 * time.Hour, 7 * 24 * time.Hour, 100, true},
		{"small correction", time.Minute, 0, 24, false},
		{"deadline rounding", time.Minute, time.Minute, 20, false},
		{"rolling recovery", time.Hour, time.Hour, 80, false},
		{"fast rolling recovery", time.Minute, time.Minute, 80, false},
	} {
		t.Run(tc.name, func(t *testing.T) {
			r := reset.Add(tc.moved)
			b := QuotaPoint{At: at.Add(tc.gap), Left: tc.left, ResetsAt: &r}
			if got := newCycle(a, b); got != tc.want {
				t.Fatalf("cycle break = %v, want %v", got, tc.want)
			}
			if tc.want && len(addPoint([]QuotaPoint{a}, b)) != 2 {
				t.Fatal("reset folded into previous cycle")
			}
		})
	}
}

// TestMergeQuotaHistory: another computer's points join this one's: the
// union, sorted, two within half a minute of each other the newer one,
// and merging the same again changes nothing.
func TestMergeQuotaHistory(t *testing.T) {
	testenv.SetHome(t, t.TempDir())
	t.Setenv("XDG_CONFIG_HOME", t.TempDir())
	t0 := time.Date(2026, 10, 3, 8, 0, 0, 0, time.UTC)
	r := t0.Add(4 * time.Hour)
	at := func(m int) time.Time { return t0.Add(time.Duration(m) * time.Minute) }
	noteQuotaHistory([]SubscriptionQuota{histCard("a@x.com", 10, r, 0, r)}, at(0))
	noteQuotaHistory([]SubscriptionQuota{histCard("a@x.com", 30, r, 0, r)}, at(20))

	other := quotaHist{
		"codex|a@x.com": {"5 hours": {
			{At: at(10), Left: 80, ResetsAt: &r},
			{At: at(20).Add(10 * time.Second), Left: 69, ResetsAt: &r}, // near this one's: the newer stays
			{At: at(40), Left: 60, ResetsAt: &r},
		}},
		"claude|b@y.com": {"Weekly": {{At: at(5), Left: 50}}},
	}
	data, _ := json.Marshal(other)
	if err := MergeQuotaHistory(data, at(41)); err != nil {
		t.Fatal(err)
	}
	five := lineOf(t, QuotaHistories(time.Time{}, "", ""), "a@x.com", "5 hours")
	lefts := []float64{}
	for _, p := range five {
		lefts = append(lefts, p.Left)
	}
	if len(lefts) != 4 || lefts[0] != 90 || lefts[1] != 80 || lefts[2] != 69 || lefts[3] != 60 {
		t.Fatalf("merged = %v", lefts)
	}
	lineOf(t, QuotaHistories(time.Time{}, "", ""), "b@y.com", "Weekly")

	before := string(QuotaHistoryData())
	if err := MergeQuotaHistory(data, at(41)); err != nil {
		t.Fatal(err)
	}
	if string(QuotaHistoryData()) != before {
		t.Error("merging the same points again changed the file")
	}
	if err := MergeQuotaHistory([]byte("{nope"), at(41)); err == nil {
		t.Error("a broken file merged")
	}
}

// max2020 on Discord: an Antigravity card had no curve and no "runs out
// at this pace" line, as its rows are its pools' windows, which are aside
// for routing, and its models' own windows are a family's. Each pool's
// window is kept under its pool's name, as the card's line looks it up;
// the models' windows still aren't, nor another window set aside.
func TestQuotaHistoryKeepsAntigravityPools(t *testing.T) {
	testenv.SetHome(t, t.TempDir())
	t.Setenv("XDG_CONFIG_HOME", t.TempDir())
	t0 := time.Date(2026, 10, 27, 8, 0, 0, 0, time.UTC)
	r5, rw := t0.Add(3*time.Hour), t0.Add(4*24*time.Hour)
	card := func(gemini float64) []SubscriptionQuota {
		return []SubscriptionQuota{{Provider: "antigravity", Name: "Antigravity", User: "m@x.com", Windows: []QuotaWindow{
			{Name: "Gemini 3.8 Flash (Medium)", Model: "gemini-3.8-flash-medium", Family: "Gemini", Pool: "Gemini", Used: gemini, ResetsAt: &r5},
			{Name: "Claude Sonnet 4.6 (Thinking)", Model: "claude-sonnet-4-6-thinking", Family: "Claude", Pool: "Claude & GPT", Used: 40, ResetsAt: &r5},
			{Name: "5 hours", Pool: "Gemini", Span: 5 * time.Hour, Aside: true, Used: gemini, ResetsAt: &r5},
			{Name: "7 days", Pool: "Gemini", Span: 7 * 24 * time.Hour, Aside: true, Used: gemini / 2, ResetsAt: &rw},
			{Name: "5 hours", Pool: "Claude & GPT", Span: 5 * time.Hour, Aside: true, Used: 40, ResetsAt: &r5},
			{Name: "Extra", Aside: true, Used: 10, ResetsAt: &rw},
		}}}
	}
	noteQuotaHistory(card(10), t0)
	noteQuotaHistory(card(30), t0.Add(time.Hour))
	hs := QuotaHistories(t0.Add(-time.Hour), "", "")
	if len(hs) != 1 || len(hs[0].Lines) != 3 {
		t.Fatalf("histories = %+v, want the three pool windows' lines", hs)
	}
	five := lineOf(t, hs, "m@x.com", "Gemini · 5 hours")
	if len(five) != 2 || five[0].Left != 90 || five[1].Left != 70 || five[0].Start == nil || !five[0].Start.Equal(r5.Add(-5*time.Hour)) {
		t.Errorf("Gemini · 5 hours = %+v", five)
	}
	if week := lineOf(t, hs, "m@x.com", "Gemini · 7 days"); len(week) != 2 || week[1].Left != 85 || !week[0].Start.Equal(rw.Add(-7*24*time.Hour)) {
		t.Errorf("Gemini · 7 days = %+v", week)
	}
	if cl := lineOf(t, hs, "m@x.com", "Claude & GPT · 5 hours"); len(cl) != 2 || cl[0].Left != 60 {
		t.Errorf("Claude & GPT · 5 hours = %+v", cl)
	}
}

// chen on Discord (v0.1.5847): Raccoon's Daily pool, 3,435 of 4,200
// credits left with no reset, is given 300 a day and each 300 lapses
// after a week, so its whole moves with the grants. A reading of such a
// window keeps its whole (Limit), and two readings that left the same
// percent of different wholes aren't one flat run; a window with a reset
// keeps no whole.
func TestQuotaHistoryKeepsAPoolsWhole(t *testing.T) {
	testenv.SetHome(t, t.TempDir())
	t.Setenv("XDG_CONFIG_HOME", t.TempDir())
	t0 := time.Date(2026, 12, 6, 8, 0, 0, 0, time.UTC)
	reset := t0.Add(5 * 24 * time.Hour)
	card := func(left, limit float64) []SubscriptionQuota {
		return []SubscriptionQuota{{Provider: "raccoon", User: "r@x.com", Windows: []QuotaWindow{
			{Name: "Daily pool", Used: 100 * (limit - left) / limit, Amount: limit - left, Limit: limit, Unit: "credits"},
			{Name: "Month", Used: 50, Amount: 5, Limit: 10, Unit: "credits", ResetsAt: &reset},
		}}}
	}
	noteQuotaHistory(card(3600, 4200), t0)
	noteQuotaHistory(card(3600, 4200), t0.Add(time.Hour))
	// the same 85.71% of a larger whole: 300 more credits, not a flat run
	noteQuotaHistory(card(3900, 4550), t0.Add(2*time.Hour))
	hs := QuotaHistories(t0.Add(-time.Hour), "raccoon", "")
	pool := lineOf(t, hs, "r@x.com", "Daily pool")
	if len(pool) != 3 {
		t.Fatalf("pool = %+v, want 3 points", pool)
	}
	for i, want := range []float64{4200, 4200, 4550} {
		if pool[i].Limit != want {
			t.Errorf("point %d whole = %v, want %v", i, pool[i].Limit, want)
		}
	}
	if month := lineOf(t, hs, "r@x.com", "Month"); month[0].Limit != 0 {
		t.Errorf("a window with a reset kept its whole: %+v", month[0])
	}
}

// A vendor transiently returning 100% with reset = now + span (or dropping
// resetsAt for one poll) and then immediately returning to the exact prior
// fixed-deadline cycle must not split the real cycle into phantom 2-3 minute
// segments, both while recording live and when reading/merging existing files.
func TestQuotaHistoryTransientGlitchDebouncedAndCleaned(t *testing.T) {
	testenv.SetHome(t, t.TempDir())
	t.Setenv("XDG_CONFIG_HOME", t.TempDir())
	t0 := time.Date(2026, 12, 6, 5, 12, 54, 0, time.UTC)
	realReset := t0.Add(7 * 24 * time.Hour)
	day3 := t0.Add(3 * 24 * time.Hour)

	agCard := func(used float64, reset *time.Time) []SubscriptionQuota {
		return []SubscriptionQuota{{Provider: "antigravity", Name: "Antigravity", User: "u@x.com", Windows: []QuotaWindow{
			{Name: "7 days", Pool: "Gemini", Span: 7 * 24 * time.Hour, Aside: true, Used: used, ResetsAt: reset},
		}}}
	}

	// 1) Write-time debounce via noteQuotaHistory/addPoint:
	//    64.28% left -> transient 100% (reset = now + 7d) -> back to 64.28% on realReset.
	noteQuotaHistory(agCard(10, &realReset), t0.Add(time.Hour))
	noteQuotaHistory(agCard(35.72, &realReset), day3)
	glitchReset := day3.Add(2*time.Minute + 7*24*time.Hour)
	noteQuotaHistory(agCard(0, &glitchReset), day3.Add(2*time.Minute))
	noteQuotaHistory(agCard(35.72, &realReset), day3.Add(5*time.Minute))
	// Also test a 1-poll nil-resetsAt dropout returning to realReset.
	noteQuotaHistory(agCard(35.72, nil), day3.Add(20*time.Minute))
	noteQuotaHistory(agCard(36.50, &realReset), day3.Add(23*time.Minute))

	pts := lineOf(t, QuotaHistories(time.Time{}, "antigravity", "u@x.com"), "u@x.com", "Gemini · 7 days")
	for i := 1; i < len(pts); i++ {
		if newCycle(pts[i-1], pts[i]) {
			t.Fatalf("unexpected cycle break at index %d: %+v -> %+v", i, pts[i-1], pts[i])
		}
	}
	if len(pts) < 3 || pts[0].Left != 90 || pts[len(pts)-1].Left != 63.5 {
		t.Fatalf("unexpected points after live debounce: %+v", pts)
	}

	// 2) Read-time cleaning (parseQuotaHist) on an already-written file with
	//    back-to-back repeated glitches (A -> G1 -> A2 -> G2 -> A3) must preserve
	//    A, A2, A3 and drop only G1 and G2.
	realStart := t0
	g1At := day3.Add(2 * time.Minute)
	g1Reset := g1At.Add(7 * 24 * time.Hour)
	g2At := day3.Add(8 * time.Minute)
	g2Reset := g2At.Add(7 * 24 * time.Hour)
	dirty := quotaHist{
		"antigravity|dirty@x.com": {
			"Gemini · 7 days": {
				{At: t0.Add(time.Hour), Left: 90, Start: &realStart, ResetsAt: &realReset},
				{At: day3, Left: 64.28, Start: &realStart, ResetsAt: &realReset},
				{At: g1At, Left: 100, Start: &g1At, ResetsAt: &g1Reset},
				{At: day3.Add(5 * time.Minute), Left: 64.28, Start: &realStart, ResetsAt: &realReset},
				{At: g2At, Left: 100, Start: &g2At, ResetsAt: &g2Reset},
				{At: day3.Add(11 * time.Minute), Left: 63.20, Start: &realStart, ResetsAt: &realReset},
			},
		},
	}
	raw, err := json.Marshal(dirty)
	if err != nil {
		t.Fatal(err)
	}
	parsed, err := parseQuotaHist(raw)
	if err != nil {
		t.Fatal(err)
	}
	cleaned := parsed["antigravity|dirty@x.com"]["Gemini · 7 days"]
	if len(cleaned) != 4 {
		t.Fatalf("cleaned len = %d, want 4 (A0, A1, A2, A3): %+v", len(cleaned), cleaned)
	}
	for i := 1; i < len(cleaned); i++ {
		if newCycle(cleaned[i-1], cleaned[i]) {
			t.Fatalf("cleaned history still has cycle break at %d: %+v -> %+v", i, cleaned[i-1], cleaned[i])
		}
	}
	if !cleaned[2].At.Equal(day3.Add(5 * time.Minute)) {
		t.Fatalf("intermediate real point A2 was dropped: %+v", cleaned)
	}

	// 3) MergeQuotaHistory cleans glitches coming from another device and stays idempotent.
	if err := MergeQuotaHistory(raw, day3.Add(12*time.Minute)); err != nil {
		t.Fatal(err)
	}
	merged := lineOf(t, QuotaHistories(time.Time{}, "antigravity", "dirty@x.com"), "dirty@x.com", "Gemini · 7 days")
	if len(merged) != 4 {
		t.Fatalf("merged len = %d, want 4: %+v", len(merged), merged)
	}
	before := string(QuotaHistoryData())
	if err := MergeQuotaHistory(raw, day3.Add(12*time.Minute)); err != nil {
		t.Fatal(err)
	}
	if string(QuotaHistoryData()) != before {
		t.Error("re-merging same dirty payload modified the cleaned history file")
	}
}

// Negative checks: real short active sessions between idle (nil-deadline)
// readings, real refills on an unchanged deadline, permanent deadline resets,
// and long excursions (> quotaGlitchMaxSpan) must never be dropped.
func TestQuotaHistoryGlitchCleanerPreservesRealCycles(t *testing.T) {
	t0 := time.Date(2026, 12, 1, 8, 0, 0, 0, time.UTC)

	// 1) Short real Claude 5-hour session (2 points, 10m) sandwiched between two idle nil-reset readings.
	r5 := t0.Add(5 * time.Hour)
	claudePts := []QuotaPoint{
		{At: t0, Left: 100},
		{At: t0.Add(time.Hour), Left: 96, ResetsAt: &r5},
		{At: t0.Add(time.Hour + 10*time.Minute), Left: 92, ResetsAt: &r5},
		{At: t0.Add(7 * time.Hour), Left: 100},
	}
	if got := cleanQuotaGlitches(claudePts); len(got) != 4 {
		t.Fatalf("short active session between nil-reset points was dropped: %+v", got)
	}
	live := []QuotaPoint{claudePts[0]}
	for _, p := range claudePts[1:] {
		live = addPoint(live, p)
	}
	if len(live) != 4 {
		t.Fatalf("addPoint dropped short active session between nil-reset points: %+v", live)
	}

	// 2) Real refill with unchanged deadline (20% -> 100% -> 95%): must keep cycle break.
	r7 := t0.Add(7 * 24 * time.Hour)
	refillPts := []QuotaPoint{
		{At: t0, Left: 20, ResetsAt: &r7},
		{At: t0.Add(5 * time.Minute), Left: 100, ResetsAt: &r7},
		{At: t0.Add(12 * time.Minute), Left: 95, ResetsAt: &r7},
	}
	if got := cleanQuotaGlitches(refillPts); len(got) != 3 || !newCycle(got[0], got[1]) {
		t.Fatalf("real refill with unchanged deadline lost break: %+v", got)
	}

	// 3) Excursion lasting longer than quotaGlitchMaxSpan (>30m) is preserved.
	otherReset := t0.Add(10 * 24 * time.Hour)
	longPts := []QuotaPoint{
		{At: t0, Left: 60, ResetsAt: &r7},
		{At: t0.Add(5 * time.Minute), Left: 100, ResetsAt: &otherReset},
		{At: t0.Add(45 * time.Minute), Left: 100, ResetsAt: &otherReset},
		{At: t0.Add(50 * time.Minute), Left: 60, ResetsAt: &r7},
	}
	if got := cleanQuotaGlitches(longPts); len(got) != 4 {
		t.Fatalf("excursion longer than quotaGlitchMaxSpan was dropped: %+v", got)
	}
}
