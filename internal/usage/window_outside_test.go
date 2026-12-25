package usage

import (
	"cmp"
	"fmt"
	"math"
	"math/rand"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/yetone/magpie/internal/provider"
)

// What the whole of a shared account says beside it, on the card and past
// its log's start: the points used elsewhere, or that they can't be told.
func TestWindowHoldsTellsUseElsewhere(t *testing.T) {
	holdsHome(t)
	now := time.Date(2026, 10, 14, 12, 0, 0, 0, time.UTC)
	user := "sample@example.com"
	cards, points, start := sharedWeek(t, now, user)
	hist := keepReadings(t, user, points, now)
	h := WithWindowHolds(cards, now)[0].Windows[0].Holds
	if h == nil || h.Used != 100 || h.Outside != 70 || !h.Low || h.Routed.Tokens != 300000 {
		t.Fatalf("the shared week: %+v, want 70 of 100 points used elsewhere, and maybe more", h)
	}

	price, own := apiPricer(), provider.UsageRenames()
	reckon := func(first time.Time, use func(Record) bool) provider.QuotaWindow {
		visit := func(from time.Time, fn func(Record)) {
			for _, r := range Load(from) {
				if use(r) {
					fn(r)
				}
			}
		}
		out := windowHolds(cards, hist, now, first, price, own, nil, func(fn func(Record)) { visit(start, fn) })
		return fillDeltaHolds(out, cards, hist, now, first, price, own, nil, visit)[0].Windows[0]
	}
	// a log begun two days in: the same, over what fell since
	late := start.Add(48 * time.Hour)
	w := reckon(late, func(r Record) bool { return !r.Time.Before(late) })
	if w.Holds == nil || !w.Holds.Delta || w.Holds.Used != 70 || w.Holds.Outside != 50 || w.Holds.Tokens != 1000000 {
		t.Errorf("from an in-window delta: %+v (%q), want 50 of 70 points used elsewhere", w.Holds, w.HoldsWhy)
	}
	// one day of magpie's calls beside a week of someone else's
	oneDay := func(r Record) bool { return r.Time.Before(start.Add(24 * time.Hour)) }
	for name, first := range map[string]time.Time{"from its start": start.Add(-time.Hour), "from a delta": start.Add(time.Minute)} {
		if w := reckon(first, oneDay); w.Holds != nil || w.HoldsWhy != provider.HoldsOutside || w.Routed == nil {
			t.Errorf("%s, five points of magpie's: %+v, why %q; want none, why %q", name, w.Holds, w.HoldsWhy, provider.HoldsOutside)
		}
	}
	// card Used lagging behind history falls so Used - outside < HoldsFloor:
	// must refuse as HoldsOutside instead of dividing by <= 0
	lagged := slices.Clone(cards)
	lagged[0].Windows = slices.Clone(cards[0].Windows)
	lagged[0].Windows[0].Used = 70
	if got := WithWindowHolds(lagged, now)[0].Windows[0]; got.Holds != nil || got.HoldsWhy != provider.HoldsOutside {
		t.Errorf("lagged card Used <= outside: holds=%+v why=%q, want nil / %q", got.Holds, got.HoldsWhy, provider.HoldsOutside)
	}
}

// A window whose reset moves with the clock gives its share back as it
// goes, so its falls say nothing of who used it.
func TestOutsideLeavesARollingWindowAlone(t *testing.T) {
	start := time.Date(2026, 10, 14, 0, 0, 0, 0, time.UTC)
	var pts []provider.QuotaPoint
	for i := range 20 {
		at := start.Add(time.Duration(i) * time.Hour)
		reset := at.Add(24 * time.Hour)
		pts = append(pts, provider.QuotaPoint{At: at, Left: 100 - float64(2*i), ResetsAt: &reset})
	}
	calls := []spendCall{{at: start.Add(time.Minute), end: start.Add(2 * time.Minute), cost: 1, tokens: 1, priced: true, model: "a"}}
	if o := outsideIn(pts, calls); o != (outsideUse{}) {
		t.Errorf("a rolling window: %+v", o)
	}
	for i := range pts {
		pts[i].ResetsAt = pts[0].ResetsAt
	}
	if o := outsideIn(pts, calls); !o.unclear {
		t.Errorf("the same falls to a fixed reset: %+v, want use elsewhere", o)
	}
}

// simSpell is a time of use, from the window's start.
type simSpell struct{ from, to time.Duration }

// simModel is a model as magpie prices it, a call's mean cost, and as its
// vendor weighs a dollar of it.
type simModel struct {
	name         string
	cost, weight float64
}

type simCase struct {
	name     string
	mine     func(*rand.Rand, time.Duration) []simSpell
	theirs   func(*rand.Rand, time.Duration, []simSpell) []simSpell
	rate     float64 // their pace over magpie's
	models   []simModel
	every    time.Duration // between readings
	late     time.Duration // the most a reading lags
	refilled bool          // the vendor refilled it halfway, to the same reset
	alone    bool
}

// simResult is an estimate against the known whole: 0 is right, -0.5 half.
type simResult struct {
	old, now float64
	o        outsideUse
}

func simSpells(perDay float64, long time.Duration) func(*rand.Rand, time.Duration) []simSpell {
	return func(r *rand.Rand, span time.Duration) []simSpell {
		n := max(1, int(math.Round(perDay*span.Hours()/24)))
		slot := span / time.Duration(n)
		var out []simSpell
		for i := range n {
			l := min(slot, time.Duration(float64(long)*(0.6+0.8*r.Float64())))
			at := time.Duration(i)*slot + time.Duration(r.Float64()*float64(slot-l))
			out = append(out, simSpell{at, at + l})
		}
		return out
	}
}

// run is one window of c: calls of magpie's and someone else's draw on it
// until fill percent is used, and it is read as history keeps readings.
func (c simCase) run(seed int64, span time.Duration, fill float64) simResult {
	r := rand.New(rand.NewSource(seed))
	t0 := time.Date(2026, 11, 2, 0, 0, 0, 0, time.UTC)
	type use struct {
		at     time.Duration
		points float64
		mine   bool
	}
	var uses []use
	var calls []spendCall
	draw := func(spells []simSpell, rate float64, mine bool) {
		for _, s := range spells {
			m := c.models[r.Intn(len(c.models))]
			drift, pace := math.Exp(0.15*r.NormFloat64()), math.Exp(0.4*r.NormFloat64())
			for d := s.from; d < s.to; {
				cost := m.cost * math.Exp(0.6*r.NormFloat64())
				took := time.Duration((10 + 60*r.Float64()) * float64(time.Second))
				uses = append(uses, use{d + took, rate * cost * m.weight * drift * math.Exp(0.3*r.NormFloat64()), mine})
				if mine {
					calls = append(calls, spendCall{at: t0.Add(d), end: t0.Add(d + took), cost: cost, tokens: int64(cost * 20000), priced: true, model: m.name})
				}
				d += took + time.Duration(r.ExpFloat64()/pace*float64(time.Minute))
			}
		}
	}
	mine := c.mine(r, span)
	draw(mine, 1, true)
	if c.theirs != nil {
		draw(c.theirs(r, span, mine), cmp.Or(c.rate, 1), false)
	}
	slices.SortFunc(uses, func(a, b use) int { return cmp.Compare(a.at, b.at) })
	from := time.Duration(0)
	if c.refilled {
		from = span / 2
	}
	var sum, own float64
	for _, u := range uses {
		if u.at >= from {
			sum += u.points
			if u.mine {
				own += u.points
			}
		}
	}
	reset := t0.Add(span)
	var pts []provider.QuotaPoint
	read := func(at time.Duration, left float64) {
		p := provider.QuotaPoint{At: t0.Add(at), Left: max(0, left), ResetsAt: &reset}
		if n := len(pts); n > 1 && pts[n-1].Left == p.Left && pts[n-2].Left == p.Left {
			pts[n-1] = p
			return
		}
		pts = append(pts, p)
	}
	k, used, start := 0, 0.0, t0
	for d := time.Duration(float64(c.every) * r.Float64()); d < span; d += time.Duration(float64(c.every) * (0.7 + 0.6*r.Float64())) {
		if from > 0 && d >= from && start == t0 {
			used, start = 0, t0.Add(d)
			for k < len(uses) && uses[k].at < from {
				k++
			}
		}
		for lag := time.Duration(float64(c.late) * r.Float64()); k < len(uses) && uses[k].at <= d-lag; k++ {
			used += uses[k].points / sum * fill
		}
		read(d, 100-math.Round(used))
	}
	read(span-time.Second, 100-math.Round(fill))
	at := reset.Add(-time.Second)
	w := provider.QuotaWindow{Name: "7 days", Used: math.Round(fill), ResetsAt: &reset, Span: span}
	calls = slices.DeleteFunc(calls, func(c spendCall) bool { return c.at.Before(start) || c.at.After(at) })
	o := outsideIn(windowReadings(pts, w, start, at), calls)
	points, _ := o.ownPoints(w.Used)
	return simResult{old: own/sum - 1, now: own/sum*w.Used/points - 1, o: o}
}

func simCases(week bool) []simCase {
	every, sparse := 6*time.Minute, 6*time.Hour
	mine, some, most, little := simSpells(4, 90*time.Minute), simSpells(6, 2*time.Hour), simSpells(6, 210*time.Minute), simSpells(1, time.Hour)
	if !week {
		every, sparse = 5*time.Minute, time.Hour
		mine, some, most, little = simSpells(29, 25*time.Minute), simSpells(29, 25*time.Minute), simSpells(38, 35*time.Minute), simSpells(5, 25*time.Minute)
	}
	all := func(_ *rand.Rand, span time.Duration) []simSpell { return []simSpell{{0, span}} }
	whenever := func(f func(*rand.Rand, time.Duration) []simSpell) func(*rand.Rand, time.Duration, []simSpell) []simSpell {
		return func(r *rand.Rand, span time.Duration, _ []simSpell) []simSpell { return f(r, span) }
	}
	// at it without a stop, in the first part of the window only
	part := func(r *rand.Rand, span time.Duration, _ []simSpell) []simSpell {
		return []simSpell{{0, time.Duration(float64(span) * (0.3 + 0.2*r.Float64()))}}
	}
	idle := func(r *rand.Rand, span time.Duration, mine []simSpell) (out []simSpell) {
		gap, at := 15*time.Minute, time.Duration(0)
		if !week {
			gap = 3 * time.Minute
		}
		for _, s := range append(slices.Clone(mine), simSpell{span, span}) {
			if free := s.from - at - 2*gap; free > gap {
				out = append(out, simSpell{at + gap, at + gap + time.Duration(float64(free)*(0.5+0.5*r.Float64()))})
			}
			at = s.to
		}
		return out
	}
	same := func(_ *rand.Rand, _ time.Duration, mine []simSpell) []simSpell { return mine }
	one := []simModel{{"a", 1, 1}}
	two := []simModel{{"a", 1, 1}, {"b", 0.6, 2}}
	late := 8 * time.Minute
	return []simCase{
		{name: "alone", mine: mine, models: one, every: every, alone: true},
		{name: "alone, two models", mine: mine, models: two, every: every, alone: true},
		{name: "alone, late readings", mine: mine, models: one, every: every, late: late, alone: true},
		{name: "alone, late, two models", mine: mine, models: two, every: every, late: late, alone: true},
		{name: "alone, few readings", mine: mine, models: two, every: sparse, alone: true},
		{name: "alone without a stop", mine: all, models: one, every: every, late: late, alone: true},
		{name: "alone, refilled halfway", mine: mine, models: two, every: every, refilled: true, alone: true},
		{name: "others only when idle", mine: mine, theirs: idle, models: one, every: every},
		{name: "others in the first part", mine: mine, theirs: part, models: one, every: every},
		{name: "first part, two models", mine: mine, theirs: part, models: two, every: every},
		{name: "first part, refilled", mine: mine, theirs: part, models: one, every: every, refilled: true},
		{name: "others a little", mine: mine, theirs: whenever(little), models: one, every: every},
		{name: "partly overlapping", mine: mine, theirs: whenever(some), models: one, every: every},
		{name: "partly, others 3 times", mine: mine, theirs: whenever(some), rate: 3, models: one, every: every},
		{name: "partly, late readings", mine: mine, theirs: whenever(some), models: one, every: every, late: late},
		{name: "partly, two models", mine: mine, theirs: whenever(some), models: two, every: every},
		{name: "partly, refilled halfway", mine: mine, theirs: whenever(some), models: one, every: every, refilled: true},
		{name: "partly, few readings", mine: mine, theirs: whenever(some), models: one, every: sparse},
		{name: "mostly overlapping", mine: mine, theirs: whenever(most), models: one, every: every},
		{name: "others without a stop", mine: mine, theirs: whenever(all), models: one, every: every},
		{name: "others only beside", mine: mine, theirs: same, models: one, every: every},
	}
}

// simSum is a case's runs: errors as quantiles, and the parts of all runs.
type simSum struct {
	oldMid, oldWide, nowMid, nowWide float64
	told, same, low, lowBad, bad, hi float64
}

func (c simCase) sum(runs int, span time.Duration, fill float64) (s simSum) {
	var old, oldAbs, now, nowAbs []float64
	var told, same, low, lowBad, bad, hi int
	for seed := range runs {
		x := c.run(int64(seed), span, fill)
		old, oldAbs = append(old, x.old), append(oldAbs, math.Abs(x.old))
		if x.o.unclear {
			continue
		}
		told++
		now, nowAbs = append(now, x.now), append(nowAbs, math.Abs(x.now))
		if x.o == (outsideUse{}) {
			same++
		}
		if x.o.low {
			low++
		}
		switch {
		case x.now > 0.25:
			hi++
		case x.now < -0.25 && x.o.low:
			lowBad++
		case x.now < -0.25:
			bad++
		}
	}
	n := float64(runs)
	s.told, s.same, s.low, s.lowBad, s.bad, s.hi = float64(told)/n, float64(same)/n, float64(low)/n, float64(lowBad)/n, float64(bad)/n, float64(hi)/n
	at := func(xs []float64, q float64) float64 {
		if len(xs) == 0 {
			return math.NaN()
		}
		slices.Sort(xs)
		return xs[int(math.Round(q*float64(len(xs)-1)))]
	}
	s.oldMid, s.oldWide, s.nowMid, s.nowWide = at(old, 0.5), at(oldAbs, 0.9), at(now, 0.5), at(nowAbs, 0.9)
	return s
}

// Windows whose whole is known, read as vendors tell theirs (whole percents,
// some late, calls priced otherwise than they are weighed): one user's is
// reckoned as before, to the point; with others it is far nearer where some
// of magpie's use was alone, and else it is said that it can't be told or may
// be low, unless the readings show no use elsewhere or hardly any. The table, with -v, is each case's error before and
// now (median / the 90th percentile of its size) and the parts of the runs
// told, unchanged, and off by over a quarter: said to maybe read low, not
// said, and too high.
func TestOutsideUseSimulated(t *testing.T) {
	var b strings.Builder
	pc := func(x float64) string { return fmt.Sprintf("%.0f%%", 100*x) }
	for _, week := range []bool{true, false} {
		span, name := 7*24*time.Hour, "7 days"
		if !week {
			span, name = 5*time.Hour, "5 hours"
		}
		for _, fill := range []float64{100, 40} {
			fmt.Fprintf(&b, "\n%s, %v%% used\n%-26s %13s %13s %6s %6s | %6s %6s %6s\n", name, fill, "", "before", "now", "told", "same", "low ok", "low", "high")
			for _, c := range simCases(week) {
				s := c.sum(120, span, fill)
				fmt.Fprintf(&b, "%-26s %6s /%5s %6s /%5s %6s %6s | %6s %6s %6s\n", c.name, pc(s.oldMid), pc(s.oldWide), pc(s.nowMid), pc(s.nowWide), pc(s.told), pc(s.same), pc(s.lowBad), pc(s.bad), pc(s.hi))
				if c.alone && s.same < 1 {
					t.Errorf("%s, %v%%, %s: one user's estimate changed in %s of the runs", name, fill, c.name, pc(1-s.same))
				}
				if s.bad > s.same+0.15 && c.theirs != nil {
					t.Errorf("%s, %v%%, %s: use elsewhere seen, and over a quarter too low with no word of it in %s of the runs", name, fill, c.name, pc(s.bad))
				}
				if s.hi > 0.1 {
					t.Errorf("%s, %v%%, %s: over a quarter too high in %s of the runs", name, fill, c.name, pc(s.hi))
				}
			}
		}
	}
	t.Log(b.String())
}
