package usage

// What a whole subscription window holds (Chiao on Discord): the Usage
// page's account cards show each window's share used, as the vendor reads
// it; magpie knows what it routed through the account since the window
// began, so the whole is about that over the share. It is told only where
// that is honest: the window's start and the account's calls are known,
// magpie's log reaches back to the start, and enough of it is used for a
// rounded percent to scale up (provider.HoldsFloor).

import (
	"math"
	"slices"
	"strings"
	"time"

	"github.com/yetone/magpie/internal/catalog"
	"github.com/yetone/magpie/internal/provider"
	"github.com/yetone/magpie/internal/settings"
)

// magpie quota --json and GET /v1/magpie/quotas tell the same whole as the
// Usage page (#2333).
func init() { provider.ReckonHolds = WithWindowHolds }

// WithWindowHolds is qs with each window's Holds and Routed reckoned from
// the log (both gateway calls and deduplicated local direct session calls),
// as it stood at now. qs itself, which the caller may share, is left as it is.
//
// A window whose whole Holds doesn't tell, where its vendor gives only a
// share used, has its whole in money (Spend) from magpie's spend against
// the share's fall instead, where the readings bear it out
// (window_spend.go); the log is read once for both.
func WithWindowHolds(qs []provider.SubscriptionQuota, now time.Time) []provider.SubscriptionQuota {
	hist := func(prov string) []provider.QuotaHistory {
		return provider.QuotaHistories(now.Add(-spendKept), prov, "")
	}
	since, ok := holdsSince(qs, now)
	if !ok { // none can be reckoned: each one only says why
		spends := planSpends(qs, now, time.Time{}, hist)
		out := windowHolds(qs, nil, now, time.Time{}, nil, provider.Renames{}, nil, func(func(Record)) {})
		from, wait := spends.since()
		if !wait {
			return spends.apply(out, time.Time{})
		}
		s := readLogSnapshot()
		priceOf, renamed := apiPricer(), provider.UsageRenames()
		s.visit(from, func(r Record) { spends.see(qs, r, priceOf, renamed, nil) })
		return spends.apply(out, s.firstOwn)
	}
	s := readLogSnapshot()
	histSince := since
	if s.firstOwn.IsZero() || s.firstOwn.After(since) {
		// Direct-only users (no older gateway log) may have local session logs
		// predating since; look back 24h so earliestDirect can confirm full
		// coverage before the window began without scanning unbounded history.
		histSince = since.Add(-24 * time.Hour)
	}
	h := provider.QuotaHistories(histSince, "", "")
	agyTimeline := provider.AgyActiveTimeline(histSince)
	started := withRecordedWindowStarts(qs, h, now)
	dry := dryRuns(started, h, now)
	priceOf := apiPricer()
	renames := provider.UsageRenames()
	from := since
	directRecs, earliestDirect := directQuotaRecords(started, h, agyTimeline, now, directRowsSince(histSince, now, s))
	first := s.firstOwn
	if !earliestDirect.IsZero() && (first.IsZero() || earliestDirect.Before(first)) {
		first = earliestDirect
	}
	spends := planSpends(started, now, first, hist)
	if t, wait := spends.since(); wait && t.Before(from) {
		from = t
	}
	visitAll := func(at time.Time, fn func(Record)) {
		s.visit(at, fn)
		for _, r := range directRecs {
			if at.IsZero() || !r.Time.Before(at) {
				fn(r)
			}
		}
	}
	out := windowHolds(started, h, now, first, priceOf, renames, dry, func(fn func(Record)) {
		visitAll(from, func(r Record) {
			spends.see(started, r, priceOf, renames, nil)
			if !r.Time.Before(since) {
				fn(r)
			}
		})
	})
	out = fillDeltaHolds(out, started, h, now, first, priceOf, renames, dry, visitAll)
	return spends.apply(withSpansOf(out, qs), first)
}

func holdsPrice(_ string, r Record, priceOf func(Record) *catalog.Price) *catalog.Price {
	return priceOf(r)
}

// directQuotaProvider maps a deduplicated direct session-file call to its
// subscription provider id when unambiguous, or "" otherwise.
func directQuotaProvider(r Row) string {
	up := strings.ToLower(strings.TrimSpace(r.SessionProvider))
	switch r.Agent {
	case "claude", "claude-desktop":
		if up == "" || up == "anthropic" || up == "claude" {
			return "claude"
		}
		return ""
	case "codex":
		if up == "" || up == "openai" || up == "codex" {
			return "codex"
		}
		return ""
	case "agy":
		if up == "" || up == "antigravity" || up == "google" {
			return "antigravity"
		}
		return ""
	default:
		switch up {
		case "copilot", "github-copilot":
			return "copilot"
		case "anthropic", "claude":
			return "claude"
		case "codex":
			return "codex"
		case "workbuddy", "workbuddy-ai":
			return "workbuddy"
		}
	}
	return ""
}

// directQuotaRecords turns deduplicated local direct session rows into
// Records attributed to matching subscription accounts in qs:
//   - exact account match via r.SessionAccount (e.g. Codex, Claude Desktop),
//   - sole-account fallback when qs has exactly one non-error account for that
//     provider (e.g. a single Claude Code CLI account),
//   - sole-active-usage fallback when multiple accounts exist for that provider
//     (e.g. 5 Antigravity accounts) but exactly one of them has Used > 0 on a
//     window that counts r.Model (the others sitting at 100% left / 0% used), or
//   - time-based attribution via per-account quota-history drop brackets and
//     (for Antigravity) the persisted agy keyring switch timeline when two or
//     more accounts have Used > 0.
func directQuotaRecords(qs []provider.SubscriptionQuota, hist []provider.QuotaHistory, agyTimeline []provider.AgyActiveEvent, now time.Time, rows []Row) ([]Record, time.Time) {
	if len(rows) == 0 {
		return nil, time.Time{}
	}
	provCards := map[string][]provider.SubscriptionQuota{}
	provUsers := map[string]map[string]string{} // provider -> lower(user) -> user
	for _, q := range qs {
		if q.Error != "" || q.From != "" || q.User == "" || q.Balance != "" {
			continue
		}
		provCards[q.Provider] = append(provCards[q.Provider], q)
		if provUsers[q.Provider] == nil {
			provUsers[q.Provider] = map[string]string{}
		}
		provUsers[q.Provider][strings.ToLower(q.User)] = q.User
	}
	soleUser := map[string]string{}
	for prov, users := range provUsers {
		if len(users) == 1 {
			for _, u := range users {
				soleUser[prov] = u
			}
		}
	}
	soleUsedFor := func(prov, model string) string {
		matched := ""
		for _, q := range provCards[prov] {
			used := false
			for _, w := range q.Windows {
				if w.Unlimited || (w.Aside && !w.PoolWindow()) || w.Family != "" || (w.Pool != "" && !w.PoolWindow()) || math.IsNaN(w.Used) {
					continue
				}
				if w.Used > 0 && w.CountsIn(q.Windows, model) {
					used = true
					break
				}
			}
			if !used {
				continue
			}
			if matched != "" && !strings.EqualFold(matched, q.User) {
				return "" // ambiguous: more than one account has usage on this window
			}
			matched = q.User
		}
		return matched
	}
	var drops quotaDropIndex
	dropsBuilt := false
	agyTL := newAgyTimelineIndex(agyTimeline)
	var out []Record
	var earliest time.Time
	for _, r := range rows {
		if r.Source != "log" || r.IsRejected() || r.Input+r.Output == 0 {
			continue
		}
		prov := directQuotaProvider(r)
		if prov == "" || len(provUsers[prov]) == 0 {
			continue
		}
		who := r.SessionAccount
		if who == "" {
			// Guard unattributed Claude fallback against non-Claude models
			// run through third-party relays.
			if prov == "claude" && !strings.Contains(strings.ToLower(r.Model), "claude") {
				continue
			}
			who = soleUser[prov]
			if who == "" {
				who = soleUsedFor(prov, r.Model)
			}
			if who == "" {
				if !dropsBuilt {
					drops = buildQuotaDropIndex(qs, hist, now)
					dropsBuilt = true
				}
				who = attributeDirectByTime(prov, r.Model, r.Time, r.Millis, drops, agyTL, provCards, provUsers)
			}
		}
		if who == "" {
			continue
		}
		rec := r.Record
		rec.Source = "log"
		rec.Provider = prov
		rec.ProviderAccount = who
		out = append(out, rec)
		if earliest.IsZero() || rec.Time.Before(earliest) {
			earliest = rec.Time
		}
	}
	return out, earliest
}

// holdsSince is the earliest start of a window that could be reckoned or
// have its routed gateway consumption summed.
func holdsSince(qs []provider.SubscriptionQuota, now time.Time) (time.Time, bool) {
	var since time.Time
	found := false
	for _, q := range qs {
		at := readAtOf(q, now)
		for _, w := range q.Windows {
			if start, _, ok := routedBounds(q, w, at); ok && (!found || start.Before(since)) {
				since, found = start, true
			}
		}
	}
	return since, found
}

// routedBounds is holdsBounds without the HoldsFloor gate, so windows with
// low share used still get their actual routed gateway totals summed.
func routedBounds(q provider.SubscriptionQuota, w provider.QuotaWindow, at time.Time) (start, end time.Time, ok bool) {
	if q.Error != "" || q.From != "" || q.User == "" || q.Balance != "" {
		return time.Time{}, time.Time{}, false
	}
	pool := w.PoolWindow() && len(provider.PoolMembers(q.Windows, w)) > 0
	if w.Unlimited || w.Aside && !pool || w.Family != "" || w.Pool != "" && !pool || math.IsNaN(w.Used) {
		return time.Time{}, time.Time{}, false
	}
	start, end, ok = w.Bounds(at)
	if !ok || !end.After(at) || !start.Before(at) {
		return time.Time{}, time.Time{}, false
	}
	return start, end, true
}

func readAtOf(q provider.SubscriptionQuota, now time.Time) time.Time {
	if q.ReadAt != nil && !q.ReadAt.After(now) {
		return *q.ReadAt
	}
	return now
}

// holdsBounds is the window of q's account to reckon w's whole over, where
// w can be: an account's own card, a window that runs out and starts again
// on a known clock, counts a whole account's or some named models' calls,
// and is used enough, and a reading not past its reset. why is empty where
// it can be, else the provider.Holds* reason it can't, or "-" for a window
// whose whole is never told (no reason worth a line on the card).
func holdsBounds(q provider.SubscriptionQuota, w provider.QuotaWindow, at time.Time) (start, end time.Time, why string) {
	if q.Error != "" || q.From != "" || q.User == "" || q.Balance != "" {
		return time.Time{}, time.Time{}, "-"
	}
	// An Antigravity pool's window is told, by its models' calls (max2020 on
	// Discord); the models' own windows drawing on it, and a pool whose
	// models aren't known, aren't.
	pool := w.PoolWindow() && len(provider.PoolMembers(q.Windows, w)) > 0
	if w.Unlimited || w.Aside && !pool || w.Family != "" || w.Pool != "" && !pool || math.IsNaN(w.Used) {
		return time.Time{}, time.Time{}, "-"
	}
	if w.Used < provider.HoldsFloor {
		return time.Time{}, time.Time{}, provider.HoldsLow
	}
	start, end, ok := w.Bounds(at)
	if !ok {
		if w.ResetsAt != nil || w.ResetSecs > 0 {
			return time.Time{}, time.Time{}, provider.HoldsNoSpan
		}
		return time.Time{}, time.Time{}, provider.HoldsNoClock
	}
	if !end.After(at) || !start.Before(at) {
		return time.Time{}, time.Time{}, "-"
	}
	return start, end, ""
}

// dryRun is a stretch in which one of an account's windows had nothing
// left (#2010, NorethSea): from the last reading that still had some (zero
// when none is known) through the first that read none, to its known reset
// or the first reading that had some again, whichever is earlier (zero
// while neither is known). A call the vendor answered in it
// may have been paid from credits (Codex) or extra usage (Claude), not
// from the windows, and nothing in the log tells which. line is the
// window's (LineName): only a call that window counts drew on it.
type dryRun struct {
	lastLeft, firstDry, refilled time.Time
	line                         string
}

// draws is whether a call to model drew on the window that ran dry, by
// ws, its card's windows. Antigravity's Claude & GPT pool running dry
// left every Gemini call answered meanwhile looking paid from credits,
// and the Gemini rows said "not enough data" though the account has no
// credits (tmr11235 on X). A window the card no longer has may have
// counted any call.
func (d dryRun) draws(ws []provider.QuotaWindow, model string) bool {
	for _, w := range ws {
		if w.Family == "" && w.LineName() == d.line {
			return w.CountsIn(ws, model)
		}
	}
	return true
}

func (d dryRun) holds(t time.Time) bool {
	return !t.Before(d.lastLeft) && (d.refilled.IsZero() || t.Before(d.refilled))
}

// dryRuns is each account's dry runs, by provider and lowercased user,
// from its windows' kept readings and the card's own reading of them.
func dryRuns(qs []provider.SubscriptionQuota, hist []provider.QuotaHistory, now time.Time) map[string][]dryRun {
	out := map[string][]dryRun{}
	lines := map[string][]provider.QuotaPoint{} // account and window → readings, oldest first
	for _, h := range hist {
		for _, l := range h.Lines {
			lines[h.Provider+"\x00"+strings.ToLower(h.User)+"\x00"+l.Name] = l.Points
		}
	}
	for _, q := range qs {
		if q.User == "" {
			continue
		}
		at := readAtOf(q, now)
		for _, w := range q.Windows {
			if w.Unlimited || w.Aside || w.Family != "" || math.IsNaN(w.Used) {
				continue
			}
			// kept under its line's name, as history keeps it: two
			// pools' "7 days" are two windows
			k := q.Provider + "\x00" + strings.ToLower(q.User) + "\x00" + w.LineName()
			pts := lines[k]
			if n := len(pts); n == 0 || pts[n-1].At.Before(at) {
				p := provider.QuotaPoint{At: at, Left: max(0, 100-w.Used), ResetsAt: w.ResetsAt}
				if p.ResetsAt == nil && w.ResetSecs > 0 {
					end := at.Add(time.Duration(w.ResetSecs) * time.Second)
					p.ResetsAt = &end
				}
				pts = append(append([]provider.QuotaPoint(nil), pts...), p)
			}
			lines[k] = pts
		}
	}
	for k, pts := range lines {
		cut := strings.LastIndex(k, "\x00")
		acct, line := k[:cut], k[cut+1:]
		var run *dryRun
		var lastLeft time.Time
		for _, p := range pts {
			// A poll may see the refill after the first call in the new
			// window. The known reset ends the dry run, not that poll, and
			// the window had some left from then: a run that starts at the
			// next reading of none goes back to the reset, not to the
			// log's start.
			if run != nil && !run.refilled.IsZero() && !p.At.Before(run.refilled) {
				out[acct] = append(out[acct], *run)
				run, lastLeft = nil, run.refilled
			}
			if p.Left <= 0 && p.ResetsAt != nil && !p.ResetsAt.After(p.At) {
				continue // a stale dry reading cannot extend an expired window
			}
			switch {
			case p.Left > 0 && run != nil:
				run.refilled = p.At
				out[acct] = append(out[acct], *run)
				run, lastLeft = nil, p.At
			case p.Left > 0:
				lastLeft = p.At
			case run == nil:
				run = &dryRun{lastLeft: lastLeft, firstDry: p.At, line: line}
			}
			if run != nil && p.ResetsAt != nil {
				run.refilled = *p.ResetsAt
			}
		}
		if run != nil {
			out[acct] = append(out[acct], *run)
		}
	}
	return out
}

// windowHolds fills in each window's Holds and Routed from the calls read
// gives: the calls of the card's provider (by the id it has now) answered
// by its account, to a model the window counts, from the window's start to
// when its share was read. first is the log's first call: a window begun
// before it has calls magpie can't see, so Holds isn't reckoned from start
// alone (fillDeltaHolds may still reckon it from an in-window delta).
// Routed is filled whenever calls were seen in the window, even when Holds
// cannot be scaled up.
//
// hist is the windows' kept readings, which show what of the share was used
// outside magpie (window_outside.go): the whole is told over the rest of it,
// or not at all where they show such use and too little of magpie's alone.
func windowHolds(qs []provider.SubscriptionQuota, hist []provider.QuotaHistory, now, first time.Time, priceOf func(Record) *catalog.Price, renamed provider.Renames, dry map[string][]dryRun, read func(func(Record))) []provider.SubscriptionQuota {
	type slot struct{ q, w int }
	type span struct{ start, end time.Time }
	type seen struct {
		pts   []provider.QuotaPoint
		calls []spendCall
	}
	lines := historyLines(hist)
	want := map[slot]span{}       // eligible for full-window Holds
	readings := map[slot]*seen{}  // of those, by their readings
	wantRouted := map[slot]span{} // eligible for actual routed window totals
	why := map[slot]string{}      // a window not reckoned, and why
	byAccount := map[string][]slot{}
	cards := map[string][]provider.QuotaWindow{} // account → its card's windows
	for i, q := range qs {
		cards[q.Provider+"\x00"+strings.ToLower(q.User)] = q.Windows
		at := readAtOf(q, now)
		for j, w := range q.Windows {
			s := slot{i, j}
			k := q.Provider + "\x00" + strings.ToLower(q.User)
			if rStart, _, ok := routedBounds(q, w, at); ok {
				wantRouted[s] = span{rStart, at}
				byAccount[k] = append(byAccount[k], s)
			}
			start, _, no := holdsBounds(q, w, at)
			switch {
			case no == "-":
				continue
			case no != "":
				why[s] = no
				continue
			case first.IsZero() || first.After(start):
				why[s] = provider.HoldsBeforeLog
				continue
			}
			want[s] = span{start, at}
			if pts := lines[k+"\x00"+w.LineName()]; len(pts) > 0 {
				readings[s] = &seen{pts: windowReadings(pts, w, start, at)}
			}
		}
	}
	if len(want) == 0 && len(wantRouted) == 0 && len(why) == 0 {
		return qs
	}
	sums := map[slot]*provider.WindowHolds{}
	unpriced := map[slot]bool{}
	type runKey struct {
		account string
		run     int
	}
	paidOtherwise := map[runKey]bool{} // the vendor answered a call after a reading of none left
	inRun := map[slot][]runKey{}       // the dry runs a counted call fell in
	read(func(r Record) {
		if r.IsRejected() || r.IsReported() || r.Input+r.Output == 0 {
			return
		}
		// who answered, not who a merge shows it under (Renames.Own)
		r.Provider = renamed.Own(r.Provider, r.Time)
		// the call answers as the account it went out as, or, when it went
		// on a key (which names no account, #557), as the key: a plan's
		// card is on the key, named as the ledger names it (#3747)
		who := r.Account()
		if who == "" {
			who = r.ProviderKeyName
		}
		acct := r.Provider + "\x00" + strings.ToLower(who)
		var runs []runKey
		for i, d := range dry[acct] {
			if !d.holds(r.Time) || !d.draws(cards[acct], r.Model) {
				continue
			}
			k := runKey{acct, i}
			runs = append(runs, k)
			if d.lastLeft.IsZero() || r.Status < 400 && !r.Time.Before(d.firstDry) {
				paidOtherwise[k] = true
			}
		}
		for _, s := range byAccount[acct] {
			b := wantRouted[s]
			if r.Time.Before(b.start) || r.Time.After(b.end) || !qs[s.q].Windows[s.w].CountsIn(qs[s.q].Windows, r.Model) {
				continue
			}
			if _, ok := want[s]; ok {
				inRun[s] = append(inRun[s], runs...)
			}
			h := sums[s]
			if h == nil {
				h = &provider.WindowHolds{Since: b.start}
				h.Routed.Since = b.start
				sums[s] = h
			}
			h.Routed.Calls++
			if r.Source == "log" {
				h.Routed.DirectCalls++
			}
			h.Routed.Tokens += int64(r.Input + r.Output)
			h.Routed.CacheRead += int64(r.CacheRead)
			h.Routed.CacheWrite += int64(r.CacheWrite)
			c := holdsCall(r, priceOf)
			h.Routed.Cost += c.cost
			if !c.priced {
				unpriced[s] = true
			}
			if o := readings[s]; o != nil {
				o.calls = append(o.calls, c)
			}
		}
	})
	out := make([]provider.SubscriptionQuota, len(qs))
	copy(out, qs)
	cloned := map[int]bool{}
	window := func(s slot) *provider.QuotaWindow {
		q := &out[s.q]
		if !cloned[s.q] { // the caller's windows are left as they are
			q.Windows, cloned[s.q] = append([]provider.QuotaWindow(nil), q.Windows...), true
		}
		return &q.Windows[s.w]
	}
	elsewhere := map[slot]outsideUse{}
	for s := range want {
		h := sums[s]
		switch {
		case h == nil || h.Routed.Tokens <= 0:
			why[s] = provider.HoldsNoneRouted
		case slices.ContainsFunc(inRun[s], func(k runKey) bool { return paidOtherwise[k] }):
			why[s] = provider.HoldsCredits
		case readings[s] != nil:
			o := outsideIn(readings[s].pts, readings[s].calls)
			if own, _ := o.ownPoints(qs[s.q].Windows[s.w].Used); o.unclear || (o.points > 0 && own < provider.HoldsFloor) {
				why[s] = provider.HoldsOutside
			} else {
				elsewhere[s] = o
			}
		}
	}
	for s, no := range why {
		window(s).HoldsWhy = no
	}
	for s, h := range sums {
		if h.Routed.Calls > 0 {
			h.Routed.Priced = !unpriced[s] && h.Routed.Cost > 0
			routedCopy := h.Routed
			window(s).Routed = &routedCopy
		}
		if _, ok := want[s]; !ok || why[s] != "" {
			continue
		}
		w := window(s)
		h.Used = w.Used
		own, outside := elsewhere[s].ownPoints(w.Used)
		h.Outside, h.Low = outside, elsewhere[s].low
		scale := 100 / own
		h.Tokens = int64(math.Round(float64(h.Routed.Tokens) * scale))
		if !unpriced[s] && h.Routed.Cost > 0 {
			h.Priced = true
			h.Cost = h.Routed.Cost * scale
		}
		w.Holds = h
	}
	return out
}

// holdsCall is r as a window's whole is reckoned from it: its cost where
// priceOf has a price for it.
func holdsCall(r Record, priceOf func(Record) *catalog.Price) spendCall {
	c := spendCall{at: r.Time, end: r.Time.Add(time.Duration(r.Millis) * time.Millisecond), model: r.Model, tokens: int64(r.Input + r.Output)}
	if priceOf != nil {
		if pr := priceOf(r); pr != nil {
			c.cost, c.priced = r.CostAt(*pr), true
		}
	}
	return c
}

// historyLines is hist's readings by provider, lowercased user and line.
func historyLines(hist []provider.QuotaHistory) map[string][]provider.QuotaPoint {
	lines := map[string][]provider.QuotaPoint{}
	for _, h := range hist {
		for _, l := range h.Lines {
			lines[h.Provider+"\x00"+strings.ToLower(h.User)+"\x00"+l.Name] = l.Points
		}
	}
	return lines
}

// fillDeltaHolds reckons a window's whole from an observed in-window delta
// when the window started before magpie's log (HoldsBeforeLog), so users
// don't stay stuck on "not enough data" when the log has two clean quota
// readings in the current cycle spanning at least HoldsFloor percent.
func fillDeltaHolds(
	out, started []provider.SubscriptionQuota,
	hist []provider.QuotaHistory,
	now, first time.Time,
	priceOf func(Record) *catalog.Price,
	renamed provider.Renames,
	dry map[string][]dryRun,
	visit func(time.Time, func(Record)),
) []provider.SubscriptionQuota {
	if first.IsZero() || len(hist) == 0 {
		return out
	}
	type slot struct{ q, w int }
	type deltaPlan struct {
		start, end time.Time
		deltaUsed  float64
		pts        []provider.QuotaPoint
	}
	lines := historyLines(hist)
	plans := map[slot]deltaPlan{}
	byAccount := map[string][]slot{}
	var earliest time.Time
	for i, q := range out {
		at := readAtOf(q, now)
		for j, w := range q.Windows {
			if w.Holds != nil || w.HoldsWhy != provider.HoldsBeforeLog {
				continue
			}
			wStart, _, ok := routedBounds(started[i], started[i].Windows[j], at)
			if !ok {
				continue
			}
			acctKey := q.Provider + "\x00" + strings.ToLower(q.User)
			rawPts := lines[acctKey+"\x00"+w.LineName()]
			if len(rawPts) == 0 {
				continue
			}
			pts := make([]provider.QuotaPoint, 0, len(rawPts)+1)
			for _, p := range rawPts {
				if !p.At.After(at) {
					pts = append(pts, p)
				}
			}
			if n := len(pts); n == 0 || pts[n-1].At.Before(at) {
				pts = append(pts, provider.QuotaPoint{At: at, Left: max(0, 100-w.Used), ResetsAt: w.ResetsAt})
			}
			// Keep only readings from the current cycle, starting at or after
			// max(wStart, first).
			floor := first
			if wStart.After(floor) {
				floor = wStart
			}
			cut := 0
			for k := len(pts) - 1; k > 0; k-- {
				if pts[k].StartsCycleAfter(pts[k-1]) {
					cut = k
					break
				}
			}
			pts = pts[cut:]
			var valid []provider.QuotaPoint
			for _, p := range pts {
				if !p.At.Before(floor) {
					valid = append(valid, p)
				}
			}
			if len(valid) < 2 {
				continue
			}
			p1, p2 := valid[0], valid[len(valid)-1]
			if !p2.At.After(p1.At) {
				continue
			}
			du := (100 - p2.Left) - (100 - p1.Left)
			if du < provider.HoldsFloor {
				continue
			}
			// Skip if any dry run overlaps the delta span.
			dryHit := false
			for _, d := range dry[acctKey] {
				if (d.refilled.IsZero() || d.refilled.After(p1.At)) && !d.lastLeft.After(p2.At) {
					dryHit = true
					break
				}
			}
			if dryHit {
				continue
			}
			s := slot{i, j}
			plans[s] = deltaPlan{start: p1.At, end: p2.At, deltaUsed: du, pts: valid}
			byAccount[acctKey] = append(byAccount[acctKey], s)
			if earliest.IsZero() || p1.At.Before(earliest) {
				earliest = p1.At
			}
		}
	}
	if len(plans) == 0 {
		return out
	}
	sums := map[slot]*provider.WindowRouted{}
	unpriced := map[slot]bool{}
	calls := map[slot][]spendCall{}
	visit(earliest, func(r Record) {
		if r.IsRejected() || r.IsReported() || r.Input+r.Output == 0 {
			return
		}
		r.Provider = renamed.Own(r.Provider, r.Time)
		who := r.Account()
		if who == "" {
			who = r.ProviderKeyName
		}
		acct := r.Provider + "\x00" + strings.ToLower(who)
		for _, s := range byAccount[acct] {
			pl := plans[s]
			if !r.Time.After(pl.start) || r.Time.After(pl.end) || !started[s.q].Windows[s.w].CountsIn(started[s.q].Windows, r.Model) {
				continue
			}
			sum := sums[s]
			if sum == nil {
				sum = &provider.WindowRouted{Since: pl.start}
				sums[s] = sum
			}
			sum.Calls++
			if r.Source == "log" {
				sum.DirectCalls++
			}
			sum.Tokens += int64(r.Input + r.Output)
			sum.CacheRead += int64(r.CacheRead)
			sum.CacheWrite += int64(r.CacheWrite)
			c := holdsCall(r, priceOf)
			sum.Cost += c.cost
			if !c.priced {
				unpriced[s] = true
			}
			calls[s] = append(calls[s], c)
		}
	})
	cloned := map[int]bool{}
	for s, sum := range sums {
		if sum.Tokens <= 0 {
			continue
		}
		pl := plans[s]
		o := outsideIn(pl.pts, calls[s])
		own, outside := o.ownPoints(pl.deltaUsed)
		if !cloned[s.q] {
			out[s.q].Windows = append([]provider.QuotaWindow(nil), out[s.q].Windows...)
			cloned[s.q] = true
		}
		if o.unclear || (outside > 0 && own < provider.HoldsFloor) {
			out[s.q].Windows[s.w].HoldsWhy = provider.HoldsOutside
			continue
		}
		scale := 100 / own
		sum.Priced = !unpriced[s] && sum.Cost > 0
		h := &provider.WindowHolds{
			Tokens:  int64(math.Round(float64(sum.Tokens) * scale)),
			Used:    pl.deltaUsed,
			Delta:   true,
			Routed:  *sum,
			Since:   pl.start,
			Outside: outside,
			Low:     o.low,
		}
		if sum.Priced {
			h.Priced = true
			h.Cost = sum.Cost * scale
		}
		out[s.q].Windows[s.w].Holds = h
		out[s.q].Windows[s.w].HoldsWhy = ""
	}
	return out
}

// apiPricer is each call's model at its API list price: its maker's, else
// the provider's own list, else the maker's of the model the user said it
// is the same as (provider.SamePriceIn), never a price the user set for the
// subscription (which may well be nothing) nor a rate it bills at. A model
// none of those prices is priced as the model the reply named (Served), as
// the ledger is (#1498). A price of nothing at all is no API price.
func apiPricer() func(Record) *catalog.Price {
	st := settings.Load()
	prices := map[[3]string]*catalog.Price{}
	one := func(providerID, model string) *catalog.Price {
		v, ok := provider.MakerPrice(model)
		if !ok || v.Cost(1e6, 1e6, 0, 0) == 0 {
			ok = false
			if p, err := provider.Find(providerID); err == nil {
				v, ok = p.ListPrice(model)
			}
		}
		if !ok || v.Cost(1e6, 1e6, 0, 0) == 0 { // the model the user said it is (#2344)
			v, ok = provider.SamePriceIn(st, providerID, model)
		}
		if !ok || v.Cost(1e6, 1e6, 0, 0) == 0 {
			return nil
		}
		pr := v
		return &pr
	}
	return func(r Record) *catalog.Price {
		served := strings.TrimSpace(r.Served)
		if served == r.Model {
			served = ""
		}
		id := r.priceID()
		k := [3]string{id, r.Model, served}
		if pr, ok := prices[k]; ok {
			return pr
		}
		pr := one(id, r.Model)
		if pr == nil && served != "" {
			pr = one(id, served)
		}
		if pr == nil {
			if fam := provider.EffortFamily(r.Model); fam != "" && fam != r.Model {
				pr = one(id, fam)
			}
		}
		prices[k] = pr
		return pr
	}
}
