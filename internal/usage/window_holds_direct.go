package usage

import (
	"math"
	"slices"
	"strings"
	"time"

	"github.com/yetone/magpie/internal/provider"
)

const (
	// quotaDropEps matches quota_history's flat-run noise threshold (0.05%).
	quotaDropEps = 0.05
	// maxCallCompletionOffset bounds how far forward r.Millis can shift a
	// direct call's timestamp when matching against quota polling intervals.
	maxCallCompletionOffset = 30 * time.Minute
)

// quotaBracket is one non-overlapping polling interval [lo, hi] on a single
// quota window line, recording whether remaining quota fell across it.
type quotaBracket struct {
	lo, hi  time.Time
	loLeft  float64
	hiLeft  float64
	dropped bool
}

type accountQuotaLine struct {
	window   provider.QuotaWindow
	span     time.Duration
	brackets []quotaBracket
}

type accountQuotaTrack struct {
	user    string
	windows []provider.QuotaWindow
	lines   []accountQuotaLine
}

// quotaDropIndex indexes per-provider, per-account quota history brackets so
// unattributed direct session calls can be matched to the unique account whose
// counting window dropped at the call's time.
type quotaDropIndex struct {
	byProvider map[string][]accountQuotaTrack
}

type quotaDropHit struct {
	user    string
	bracket quotaBracket
}

func buildQuotaDropIndex(qs []provider.SubscriptionQuota, hist []provider.QuotaHistory, now time.Time) quotaDropIndex {
	histLines := map[string][]provider.QuotaPoint{}
	for _, h := range hist {
		for _, l := range h.Lines {
			histLines[h.Provider+"\x00"+strings.ToLower(h.User)+"\x00"+l.Name] = l.Points
		}
	}
	idx := quotaDropIndex{byProvider: map[string][]accountQuotaTrack{}}
	for _, q := range qs {
		if q.Error != "" || q.From != "" || q.User == "" || q.Balance != "" {
			continue
		}
		at := readAtOf(q, now)
		liveAt := at.UTC().Truncate(time.Second)
		if liveAt.IsZero() {
			liveAt = at
		}
		track := accountQuotaTrack{user: q.User, windows: q.Windows}
		for _, w := range q.Windows {
			pool := w.PoolWindow() && len(provider.PoolMembers(q.Windows, w)) > 0
			if w.Unlimited || (w.Aside && !pool) || w.Family != "" || (w.Pool != "" && !pool) || math.IsNaN(w.Used) {
				continue
			}
			k := q.Provider + "\x00" + strings.ToLower(q.User) + "\x00" + w.LineName()
			rawPts := histLines[k]
			pts := make([]provider.QuotaPoint, 0, len(rawPts)+1)
			for _, p := range rawPts {
				if !p.At.After(at) {
					pts = append(pts, p)
				}
			}
			if len(pts) == 0 || pts[len(pts)-1].At.Before(liveAt) {
				liveLeft := math.Round(max(0, min(100, 100-w.Used))*100) / 100
				var resetsAt *time.Time
				if w.ResetsAt != nil {
					r := w.ResetsAt.UTC().Truncate(time.Second)
					resetsAt = &r
				} else if w.ResetSecs > 0 {
					r := at.Add(time.Duration(w.ResetSecs) * time.Second).UTC().Truncate(time.Second)
					resetsAt = &r
				}
				var start *time.Time
				if resetsAt != nil {
					if span := provider.WindowSpan(w); span > 0 {
						s := resetsAt.Add(-span)
						start = &s
					}
				}
				pts = append(pts, provider.QuotaPoint{At: liveAt, Left: liveLeft, Start: start, ResetsAt: resetsAt})
			}
			brackets := buildQuotaBrackets(pts)
			if len(brackets) == 0 {
				continue
			}
			track.lines = append(track.lines, accountQuotaLine{
				window:   w,
				span:     provider.WindowSpan(w),
				brackets: brackets,
			})
		}
		if len(track.lines) == 0 {
			continue
		}
		// Check shorter-span windows first (e.g. 5h before 7d) because a
		// tighter window reflects small drops more accurately and detects
		// idle stretches where a coarser window may still hold a wider span.
		slices.SortStableFunc(track.lines, func(a, b accountQuotaLine) int {
			sa, sb := a.span, b.span
			if sa <= 0 {
				sa = math.MaxInt64
			}
			if sb <= 0 {
				sb = math.MaxInt64
			}
			if sa < sb {
				return -1
			}
			if sa > sb {
				return 1
			}
			return 0
		})
		idx.byProvider[q.Provider] = append(idx.byProvider[q.Provider], track)
	}
	return idx
}

func buildQuotaBrackets(pts []provider.QuotaPoint) []quotaBracket {
	if len(pts) == 0 {
		return nil
	}
	brackets := make([]quotaBracket, 0, len(pts))
	for k, p := range pts {
		if k == 0 || p.StartsCycleAfter(pts[k-1]) {
			var lo time.Time
			if p.Start != nil && p.Start.Before(p.At) {
				lo = *p.Start
			}
			if k > 0 {
				prev := pts[k-1]
				if prev.ResetsAt != nil && !prev.ResetsAt.After(p.At) {
					if lo.IsZero() || prev.ResetsAt.After(lo) {
						lo = *prev.ResetsAt
					}
				}
				if prev.Left >= 100-quotaDropEps && prev.At.Before(p.At) {
					if lo.IsZero() || prev.At.After(lo) {
						lo = prev.At
					}
				}
				if lo.IsZero() && prev.At.Before(p.At) {
					lo = prev.At
				}
			}
			if len(brackets) > 0 && lo.Before(brackets[len(brackets)-1].hi) {
				lo = brackets[len(brackets)-1].hi
			}
			if !lo.IsZero() && lo.Before(p.At) {
				brackets = append(brackets, quotaBracket{
					lo:      lo,
					hi:      p.At,
					loLeft:  100,
					hiLeft:  p.Left,
					dropped: p.Left < 100-quotaDropEps,
				})
			}
			continue
		}
		prev := pts[k-1]
		lo := prev.At
		if len(brackets) > 0 && lo.Before(brackets[len(brackets)-1].hi) {
			lo = brackets[len(brackets)-1].hi
		}
		if lo.Before(p.At) {
			brackets = append(brackets, quotaBracket{
				lo:      lo,
				hi:      p.At,
				loLeft:  prev.Left,
				hiLeft:  p.Left,
				dropped: p.Left < prev.Left-quotaDropEps,
			})
		}
	}
	return brackets
}

func findBracket(brackets []quotaBracket, t time.Time) (quotaBracket, bool) {
	i, _ := slices.BinarySearchFunc(brackets, t, func(b quotaBracket, target time.Time) int {
		return b.hi.Compare(target)
	})
	if i >= len(brackets) {
		return quotaBracket{}, false
	}
	b := brackets[i]
	if t.Before(b.lo) || t.After(b.hi) {
		return quotaBracket{}, false
	}
	return b, true
}

func (idx quotaDropIndex) droppedAt(prov, model string, t time.Time) []quotaDropHit {
	tracks := idx.byProvider[prov]
	if len(tracks) == 0 {
		return nil
	}
	var hits []quotaDropHit
	for _, tr := range tracks {
		if b, ok := tr.droppedAt(model, t); ok {
			hits = append(hits, quotaDropHit{user: tr.user, bracket: b})
		}
	}
	return hits
}

func (tr accountQuotaTrack) droppedAt(model string, t time.Time) (quotaBracket, bool) {
	for _, line := range tr.lines {
		if !line.window.CountsIn(tr.windows, model) {
			continue
		}
		b, ok := findBracket(line.brackets, t)
		if !ok {
			continue
		}
		if b.dropped {
			return b, true
		}
		if b.loLeft <= quotaDropEps {
			// Window was already dry during this bracket; check wider windows.
			continue
		}
		// Tightest non-dry counting window stayed flat across t: this account
		// did not drop here.
		return quotaBracket{}, false
	}
	return quotaBracket{}, false
}

// agyTimelineIndex queries recorded agy keyring account transitions.
type agyTimelineIndex struct {
	events []provider.AgyActiveEvent
}

func newAgyTimelineIndex(events []provider.AgyActiveEvent) agyTimelineIndex {
	if len(events) == 0 {
		return agyTimelineIndex{}
	}
	cp := slices.Clone(events)
	slices.SortStableFunc(cp, func(a, b provider.AgyActiveEvent) int { return a.At.Compare(b.At) })
	return agyTimelineIndex{events: cp}
}

// activeAt returns the keyring account active at t. confirmed is true when an
// event at or before t explicitly placed user in the keyring; false when user
// is inferred from the first recorded switch's Prev field for times prior to
// that first switch.
func (tl agyTimelineIndex) activeAt(t time.Time) (user string, confirmed bool) {
	if len(tl.events) == 0 {
		return "", false
	}
	// Find first event strictly after t.
	i := sortSearchEventsAfter(tl.events, t)
	if i > 0 {
		return tl.events[i-1].User, true
	}
	if tl.events[0].Prev != "" {
		return tl.events[0].Prev, false
	}
	return "", false
}

// wasActiveIn reports whether user was active according to the timeline at any
// point within the open-left interval (lo, hi].
func (tl agyTimelineIndex) wasActiveIn(user string, lo, hi time.Time) bool {
	if len(tl.events) == 0 || user == "" || !lo.Before(hi) {
		return false
	}
	// Account active right after lo (covering the opening slice of (lo, hi]).
	if u, _ := tl.activeAt(lo); strings.EqualFold(u, user) {
		// Check whether an event at exact lo didn't already replace user —
		// activeAt(lo) already returns the post-event user at exact lo.
		return true
	}
	// Any transition strictly inside (lo, hi] switching into user.
	i := sortSearchEventsAfter(tl.events, lo)
	for ; i < len(tl.events) && !tl.events[i].At.After(hi); i++ {
		if strings.EqualFold(tl.events[i].User, user) {
			return true
		}
	}
	return false
}

func sortSearchEventsAfter(events []provider.AgyActiveEvent, t time.Time) int {
	lo, hi := 0, len(events)
	for lo < hi {
		mid := int(uint(lo+hi) >> 1)
		if !events[mid].At.After(t) {
			lo = mid + 1
		} else {
			hi = mid
		}
	}
	return lo
}

func callCompletionTime(start time.Time, millis int64) time.Time {
	if millis <= 0 {
		return start
	}
	d := time.Duration(millis) * time.Millisecond
	if d > maxCallCompletionOffset {
		d = maxCallCompletionOffset
	}
	return start.Add(d)
}

// attributeDirectByTime attributes a direct session call when multiple
// accounts of prov exist and more than one has Used > 0:
//  1. If exactly one account's counting quota window dropped over the call's
//     timestamp, attribute unambiguously to that account (ground truth).
//  2. If multiple accounts dropped over overlapping coarse brackets and prov
//     is antigravity with an agy keyring switch timeline, disambiguate to the
//     active keyring account only when every other dropped account's bracket
//     spanned a period where that other account was active (preventing false
//     attribution during simultaneous out-of-band multi-account usage).
//  3. If no account visibly dropped yet (e.g. tiny or freshly completed call
//     after a switch) and the agy timeline confirms an active keyring account
//     that counts model, attribute to that confirmed account.
func attributeDirectByTime(
	prov, model string,
	callStart time.Time,
	millis int64,
	drops quotaDropIndex,
	agyTL agyTimelineIndex,
	provCards map[string][]provider.SubscriptionQuota,
	provUsers map[string]map[string]string,
) string {
	callEnd := callCompletionTime(callStart, millis)
	hits := drops.droppedAt(prov, model, callEnd)
	if len(hits) == 0 && !callEnd.Equal(callStart) {
		hits = drops.droppedAt(prov, model, callStart)
	}

	if len(hits) == 1 {
		return hits[0].user
	}

	if prov != "antigravity" || len(agyTL.events) == 0 {
		return ""
	}

	active, confirmed := agyTL.activeAt(callStart)
	if active == "" {
		return ""
	}
	canon := provUsers[prov][strings.ToLower(active)]
	if canon == "" {
		return ""
	}

	if len(hits) >= 2 {
		inHits := false
		for _, h := range hits {
			if strings.EqualFold(h.user, canon) {
				inHits = true
				continue
			}
			// Every other dropped account must have been active at some point
			// inside its drop bracket (coarse polling gap spanning a switch).
			// Otherwise it dropped out-of-band concurrently: refuse to guess.
			if !agyTL.wasActiveIn(h.user, h.bracket.lo, h.bracket.hi) {
				return ""
			}
		}
		if inHits {
			return canon
		}
		return ""
	}

	// len(hits) == 0: no visible drop yet; only trust a confirmed switch/seen
	// event (not speculative Prev prior to the first recorded switch) and make
	// sure this account has a window that counts model.
	if !confirmed {
		return ""
	}
	for _, q := range provCards[prov] {
		if !strings.EqualFold(q.User, canon) {
			continue
		}
		for _, w := range q.Windows {
			pool := w.PoolWindow() && len(provider.PoolMembers(q.Windows, w)) > 0
			if w.Unlimited || (w.Aside && !pool) || w.Family != "" || (w.Pool != "" && !pool) || math.IsNaN(w.Used) {
				continue
			}
			if w.CountsIn(q.Windows, model) {
				return canon
			}
		}
	}
	return ""
}
