package provider

// What was left of each window over time (#651): each reading of an
// account's windows that magpie makes anyway (the subscriptions', a minute
// apart at most while something asks; the plans' bought with a key) is kept
// as a point — when it was read, the percent left, when the window started
// and when it starts again — so the Usage page can draw the cycle's curve
// against an even burn, and the tray its current cycle's line.
//
// Kept in quota-history.json, by provider and account name, and by window:
// the figures only — no token, no prompt, nothing else of the vendor's. A
// reading kept from before (AsOf) or failed isn't a new one; a window with no
// limit, or one set aside, has nothing to draw. Points come at least
// quotaHistGap apart within a cycle (a nearer one moves the last instead),
// and a run of the same figure is its first and last point only. A cycle
// ends where the window starts again: its reset passed, or moved further
// than the time between two readings (a rolling window's moves with it).
// A fixed deadline's refill also starts a cycle, even if the reset stays.
// Points older than quotaHistKept go, and a window keeps quotaHistMax.
//
// Other computers' points come in through the usage sync (davsync), merged
// by MergeQuotaHistory: the union of both, sorted, a point within
// quotaHistSame of the next one dropped for it.

import (
	"encoding/json"
	"github.com/yetone/magpie/internal/lazyre"
	"maps"
	"math"
	"os"
	"path/filepath"
	"slices"
	"strconv"
	"strings"
	"sync"
	"time"

	"github.com/yetone/magpie/internal/filememo"
	"github.com/yetone/magpie/internal/lastgood"
	"github.com/yetone/magpie/internal/steady"
)

const (
	quotaHistKept = 45 * 24 * time.Hour
	quotaHistMax  = 6000
	quotaHistGap  = 5 * time.Minute
	quotaHistSame = 30 * time.Second
	// a reset moved this much past the time between two readings is a
	// window started again, not a reset read a little differently
	quotaHistSlack = 5 * time.Minute
	// a brief excursion (e.g. a vendor transiently returning 100% with
	// reset = now + span, or omitting resetsAt for a poll) that returns
	// to the exact same fixed-deadline cycle is a reading glitch, not a
	// pair of real cycles
	quotaGlitchMaxPoints = 4
	quotaGlitchMaxSpan   = 30 * time.Minute
)

// QuotaPoint is one reading of a window: at At, Left percent was left;
// the window began at Start and starts again at ResetsAt, when told.
// Limit is the window's whole in its unit, kept for a window with no
// reset that tells one: a pool of credits topped up by grants (Raccoon's
// Daily pool, a Meoo account's daily login) changes its whole as it
// goes, so a percent of one reading isn't one of the next, and what is
// left in credits (Left of Limit) is what carries across a grant.
type QuotaPoint struct {
	At       time.Time  `json:"at"`
	Left     float64    `json:"left"`
	Start    *time.Time `json:"start,omitempty"`
	ResetsAt *time.Time `json:"resetsAt,omitempty"`
	Limit    float64    `json:"limit,omitempty"`
}

// StartsCycleAfter uses the same observed reset boundaries that history
// sampling preserves, including refills with an unchanged deadline.
func (p QuotaPoint) StartsCycleAfter(previous QuotaPoint) bool { return newCycle(previous, p) }

// QuotaLine is one window's points, oldest first.
type QuotaLine struct {
	Name   string       `json:"name"`
	Points []QuotaPoint `json:"points"`
}

// QuotaHistory is one account's windows over time. User is lowercased.
type QuotaHistory struct {
	Provider string      `json:"provider"`
	User     string      `json:"user"`
	Lines    []QuotaLine `json:"lines"`
}

// quotaHist is the file: account ("provider|user") → window → points.
type quotaHist map[string]map[string][]QuotaPoint

var quotaHistMu sync.Mutex

// lastNoted is each account's newest noted reading's time, kept per history
// file and in memory only: a batch whose readings are all older notes
// nothing new for that file (#1358).
var (
	lastNoted     = map[string]time.Time{}
	lastNotedPath string
)

func quotaHistPath() string { return filepath.Join(filepath.Dir(Path()), "quota-history.json") }

func parseQuotaHist(b []byte) (quotaHist, error) {
	h := quotaHist{}
	if err := json.Unmarshal(b, &h); err != nil || h == nil {
		return quotaHist{}, nil
	}
	for _, ws := range h {
		for name, pts := range ws {
			ws[name] = cleanQuotaGlitches(pts)
		}
	}
	return h, nil
}

// readQuotaHist is the history file's read; tests count the reads.
var readQuotaHist = func() quotaHist {
	if b, err := os.ReadFile(quotaHistPath()); err == nil {
		h, _ := parseQuotaHist(b)
		return h
	}
	return quotaHist{}
}

func writeQuotaHist(h quotaHist) {
	b, err := json.Marshal(h)
	if err != nil {
		// h may be the owned map, changed before encoding failed.
		quotaHistOwn = quotaHistMine{}
		return
	}
	path := quotaHistPath()
	// parseQuotaHist reads a file that doesn't parse as no history: it is
	// kept aside before it is written over, and not written over when it
	// can't be. What this process wrote last parsed, and is still there.
	if wrote, _ := quotaHistWrote(path); !wrote && lastgood.KeepUnparsed(path, lastgood.Into[quotaHist]) != nil {
		return
	}
	// nothing is this process's while it is being written: a write that
	// fails leaves the file's own history to be read again
	quotaHistOwn = quotaHistMine{}
	if err := os.MkdirAll(filepath.Dir(path), 0o700); err != nil {
		return
	}
	if writeFileAtomic(path, b) != nil {
		return
	}
	if fi, err := steady.Stat(path); err == nil {
		quotaHistOwn = quotaHistMine{path, fi, h}
	}
}

// quotaHistOwn is the history as this process last wrote it, under
// quotaHistMu. A Codex or Claude account's windows are read a minute apart
// while something asks, and each new reading read the whole file again,
// parsed it, parsed it once more to see it could be written over, and
// wrote it: with a 500 KB history, 1.9 GB of the 33 GB a live magpie
// allocated in 53 minutes. While the file is the one written, the history
// written is used instead; another process's write — the usage sync's on
// another computer reaches this one through MergeQuotaHistory, not the
// file, but the plugin host and a second magpie do write it — moves its
// time, size or inode, and the file is read again.
var quotaHistOwn quotaHistMine

type quotaHistMine struct {
	path string
	fi   os.FileInfo
	h    quotaHist
}

// quotaHistWrote reports whether path is still the file this process
// wrote last, and gives what it wrote; called under quotaHistMu.
func quotaHistWrote(path string) (bool, quotaHist) {
	o := quotaHistOwn
	if o.fi == nil || o.path != path {
		return false, nil
	}
	fi, err := steady.Stat(path)
	if err != nil || !os.SameFile(fi, o.fi) || fi.Size() != o.fi.Size() || !fi.ModTime().Equal(o.fi.ModTime()) {
		return false, nil
	}
	return true, o.h
}

// heldQuotaHist is the history to change and write back, under
// quotaHistMu: the one this process wrote while the file is still it,
// else the file's.
func heldQuotaHist() quotaHist {
	if ok, h := quotaHistWrote(quotaHistPath()); ok {
		return h
	}
	return readQuotaHist()
}

var spanWords = lazyre.New(`(?i)(\d+)\s*-?\s*(h|hr|hour|d|day|w|wk|week|month)s?\b`)

// windowSpan is how long a window runs: as its vendor said, else as its
// name says ("5 hours", "7d", "Weekly"), else 0, not known.
func windowSpan(w QuotaWindow) time.Duration {
	if w.Span > 0 {
		return w.Span
	}
	unit := map[string]time.Duration{"h": time.Hour, "hr": time.Hour, "hour": time.Hour, "d": 24 * time.Hour, "day": 24 * time.Hour,
		"w": 7 * 24 * time.Hour, "wk": 7 * 24 * time.Hour, "week": 7 * 24 * time.Hour, "month": 30 * 24 * time.Hour}
	if m := spanWords.FindStringSubmatch(w.Name); m != nil {
		if n, err := strconv.Atoi(m[1]); err == nil && n > 0 {
			return time.Duration(n) * unit[strings.ToLower(m[2])]
		}
	}
	switch n := strings.ToLower(w.Name); {
	case strings.Contains(n, "daily"):
		return 24 * time.Hour
	case strings.Contains(n, "weekly"):
		return 7 * 24 * time.Hour
	case strings.Contains(n, "monthly"):
		return 30 * 24 * time.Hour
	}
	return 0
}

// newCycle says whether b, read after a, is of a window started again.
func newCycle(a, b QuotaPoint) bool {
	if a.ResetsAt == nil && b.ResetsAt == nil {
		return b.Left > a.Left+5 // filled again
	}
	if a.ResetsAt == nil || b.ResetsAt == nil { // begun, or over
		return true
	}
	if !a.ResetsAt.After(b.At) { // its reset has passed
		return true
	}
	moved := b.ResetsAt.Sub(*a.ResetsAt)
	// A manual or vendor reset can refill a fixed window without changing
	// its deadline. Small corrections aren't a refill; a rolling deadline
	// moving with the reading isn't a fixed window's reset either.
	rolling := moved > 0 && (moved-b.At.Sub(a.At)).Abs() <= quotaHistSlack
	if !rolling && moved.Abs() <= quotaHistSlack && b.Left > a.Left+5 {
		return true
	}
	return moved > b.At.Sub(a.At)+quotaHistSlack || moved < -quotaHistSlack
}

// sameFixedCycle reports whether a and b belong to the same fixed-deadline
// cycle: both carry a concrete deadline within quotaHistSlack of each other,
// a's deadline had not passed by b, and b did not refill past a. Requiring
// non-nil deadlines on both sides avoids merging a short active session
// sandwiched between two idle (ResetsAt == nil) readings.
func sameFixedCycle(a, b QuotaPoint) bool {
	if a.ResetsAt == nil || b.ResetsAt == nil {
		return false
	}
	if !a.ResetsAt.After(b.At) {
		return false
	}
	if b.ResetsAt.Sub(*a.ResetsAt).Abs() > quotaHistSlack {
		return false
	}
	return b.Left <= a.Left+5
}

// cleanQuotaGlitches drops brief transient cycle excursions (up to
// quotaGlitchMaxPoints points spanning at most quotaGlitchMaxSpan) when the
// reading immediately afterward returns to the same fixed-deadline cycle as
// the reading before the excursion.
func cleanQuotaGlitches(pts []QuotaPoint) []QuotaPoint {
	if len(pts) < 3 {
		return pts
	}
	type seg struct{ start, end int } // [start, end) in pts
	var segs []seg
	segStart := 0
	for i := 1; i < len(pts); i++ {
		if newCycle(pts[i-1], pts[i]) {
			segs = append(segs, seg{segStart, i})
			segStart = i
		}
	}
	if len(segs) < 2 {
		return pts // fewer than 3 segments: no sandwich possible
	}
	segs = append(segs, seg{segStart, len(pts)})

	var kept []seg
	removed := false
	for i := 0; i < len(segs); i++ {
		if len(kept) > 0 && i+1 < len(segs) {
			prev := pts[kept[len(kept)-1].end-1]
			first := pts[segs[i].start]
			if newCycle(prev, first) {
				count := 0
				dropTo := -1
				for j := i; j+1 < len(segs); j++ {
					count += segs[j].end - segs[j].start
					if count > quotaGlitchMaxPoints {
						break
					}
					if pts[segs[j].end-1].At.Sub(first.At) > quotaGlitchMaxSpan {
						break
					}
					if sameFixedCycle(prev, pts[segs[j+1].start]) {
						dropTo = j
						break
					}
				}
				if dropTo >= i {
					removed = true
					i = dropTo
					continue
				}
			}
		}
		kept = append(kept, segs[i])
	}
	if !removed {
		return pts
	}
	out := make([]QuotaPoint, 0, len(pts))
	for _, s := range kept {
		out = append(out, pts[s.start:s.end]...)
	}
	return out
}

// pointOf is what w, read at at, says, if it is something to draw; a
// reset told in seconds counts from now, when the windows were made. A
// pool's window is drawn though it is aside for routing: it is the row
// the card shows, where its models' own windows are not (max2020 on
// Discord: an Antigravity card had no curve and no "runs out" line).
func pointOf(w QuotaWindow, at, now time.Time) (QuotaPoint, bool) {
	// a window started again since its reading (NotReadSince) has no share read
	if w.Unlimited || w.Aside && !w.PoolWindow() || w.NotReadSince != nil || w.Family != "" || w.Name == "" || math.IsNaN(w.Used) {
		return QuotaPoint{}, false
	}
	p := QuotaPoint{At: at.UTC().Truncate(time.Second), Left: math.Round(max(0, min(100, 100-w.Used))*100) / 100}
	reset := w.ResetsAt
	if reset == nil && w.ResetSecs > 0 {
		r := now.Add(time.Duration(w.ResetSecs) * time.Second)
		reset = &r
	}
	if reset == nil && w.Limit > 0 && !math.IsInf(w.Limit, 0) {
		p.Limit = w.Limit
	}
	if reset != nil {
		r := reset.UTC().Truncate(time.Second)
		p.ResetsAt = &r
		if span := windowSpan(w); span > 0 {
			s := r.Add(-span)
			p.Start = &s
		}
	}
	return p, true
}

// addPoint puts n after pts, the last moved to it when near or the same.
func addPoint(pts []QuotaPoint, n QuotaPoint) []QuotaPoint {
	k := len(pts)
	if k > 0 && !n.At.After(pts[k-1].At) {
		return pts // not newer than what is kept
	}
	// If the trailing 1..quotaGlitchMaxPoints readings briefly broke away to a
	// different/missing deadline and n returns to the exact prior fixed-deadline
	// cycle, drop that transient glitch tail before folding n onto the real cycle.
	if k >= 2 && newCycle(pts[k-1], n) {
		minG := max(1, k-quotaGlitchMaxPoints)
		for g := k - 1; g >= minG; g-- {
			if pts[k-1].At.Sub(pts[g].At) > quotaGlitchMaxSpan {
				break
			}
			if newCycle(pts[g-1], pts[g]) && sameFixedCycle(pts[g-1], n) {
				pts = pts[:g]
				k = g
				break
			}
		}
	}
	if k >= 2 {
		p1, p2 := pts[k-2], pts[k-1]
		if !newCycle(p1, p2) && !newCycle(p2, n) {
			// a grant that changed the whole changed what is left too
			flat := math.Abs(n.Left-p2.Left) < 0.05 && math.Abs(p2.Left-p1.Left) < 0.05 && n.Limit == p2.Limit && p2.Limit == p1.Limit
			if flat || n.At.Sub(p1.At) < quotaHistGap {
				pts[k-1] = n
				return pts
			}
		}
	}
	if k >= 1 && n.At.Sub(pts[k-1].At) < quotaHistSame && !newCycle(pts[k-1], n) {
		pts[k-1] = n
		return pts
	}
	return append(pts, n)
}

// prune drops what is older than kept and what is past quotaHistMax.
func (h quotaHist) prune(now time.Time) {
	cut := now.Add(-quotaHistKept)
	for key, ws := range h {
		for name, pts := range ws {
			i, _ := slices.BinarySearchFunc(pts, cut, func(p QuotaPoint, t time.Time) int { return p.At.Compare(t) })
			pts = pts[i:]
			if len(pts) > quotaHistMax {
				pts = pts[len(pts)-quotaHistMax:]
			}
			if len(pts) == 0 {
				delete(ws, name)
			} else {
				ws[name] = slices.Clip(pts)
			}
		}
		if len(ws) == 0 {
			delete(h, key)
		}
	}
}

func quotaHistKey(provider, user string) string { return provider + "|" + strings.ToLower(user) }

// noteQuotaHistory keeps what each window among qs says, at when it was
// read (ReadAt), or now: a reading handed back again from a cache (a
// Claude account's, kept until Claude Code tells it again) keeps its time
// and so isn't taken for a new one.
func noteQuotaHistory(qs []SubscriptionQuota, now time.Time) {
	quotaHistMu.Lock()
	defer quotaHistMu.Unlock()
	path := quotaHistPath()
	if lastNotedPath != path {
		// another history file: the noted times say nothing about it
		lastNoted, lastNotedPath = map[string]time.Time{}, path
	}
	// A batch of cached readings notes nothing new: every reading's time is
	// no newer than what was last noted for its account, so the file need
	// not be read and parsed for that batch again (#1358).
	skip := true
	for _, q := range qs {
		if q.Error != "" || q.AsOf != nil || q.Provider == "" {
			continue // a reading kept from before isn't a new one
		}
		at := now
		if q.ReadAt != nil && !q.ReadAt.After(now) {
			at = *q.ReadAt
		}
		key := quotaHistKey(q.Provider, q.User)
		if lastNoted[key].Before(at) {
			lastNoted[key] = at
			skip = false
		}
	}
	if skip {
		return
	}
	var h quotaHist
	changed := false
	for _, q := range qs {
		if q.Error != "" || q.AsOf != nil || q.Provider == "" {
			continue // a reading kept from before isn't a new one
		}
		at := now
		if q.ReadAt != nil && !q.ReadAt.After(now) {
			at = *q.ReadAt
		}
		for _, w := range q.Windows {
			p, ok := pointOf(w, at, now)
			if !ok {
				continue
			}
			if h == nil {
				h = heldQuotaHist()
			}
			key := quotaHistKey(q.Provider, q.User)
			if h[key] == nil {
				h[key] = map[string][]QuotaPoint{}
			}
			name := w.LineName() // Antigravity's pools each have a 5-hour window
			before := h[key][name]
			k := len(before)
			var last QuotaPoint
			if k > 0 {
				last = before[k-1]
			}
			after := addPoint(before, p)
			if len(after) != k || k > 0 && !samePoint(after[k-1], last) {
				changed = true
			}
			h[key][name] = after
		}
	}
	if !changed {
		return
	}
	h.prune(now)
	writeQuotaHist(h)
}

// mergeQuotaHist puts b's points into a: the union of both, a point within
// quotaHistSame of the next one (of the same cycle) dropped for it.
func mergeQuotaHist(a, b quotaHist) (changed bool) {
	for key, ws := range b {
		if a[key] == nil {
			a[key] = map[string][]QuotaPoint{}
		}
		for name, pts := range ws {
			old := a[key][name]
			all := slices.Concat(old, pts)
			slices.SortStableFunc(all, func(x, y QuotaPoint) int { return x.At.Compare(y.At) })
			out := all[:0:0]
			for i, p := range all {
				if i+1 < len(all) && all[i+1].At.Sub(p.At) < quotaHistSame && !newCycle(p, all[i+1]) {
					continue // the newer of two near the same
				}
				out = append(out, p)
			}
			out = cleanQuotaGlitches(out)
			if !slices.EqualFunc(old, out, samePoint) {
				a[key][name] = out
				changed = true
			}
		}
	}
	return changed
}

func samePoint(x, y QuotaPoint) bool {
	eq := func(a, b *time.Time) bool { return a == nil && b == nil || a != nil && b != nil && a.Equal(*b) }
	return x.At.Equal(y.At) && x.Left == y.Left && x.Limit == y.Limit && eq(x.Start, y.Start) && eq(x.ResetsAt, y.ResetsAt)
}

// QuotaHistoryData is this computer's history as kept, for the usage sync
// to share.
func QuotaHistoryData() []byte {
	quotaHistMu.Lock()
	defer quotaHistMu.Unlock()
	b, _ := os.ReadFile(quotaHistPath())
	return b
}

// MergeQuotaHistory merges another computer's history (as QuotaHistoryData
// gave it there) into this one's.
func MergeQuotaHistory(data []byte, now time.Time) error {
	var b quotaHist
	if err := json.Unmarshal(data, &b); err != nil {
		return err
	}
	quotaHistMu.Lock()
	defer quotaHistMu.Unlock()
	h := heldQuotaHist()
	if !mergeQuotaHist(h, b) {
		return nil
	}
	h.prune(now)
	writeQuotaHist(h)
	return nil
}

// QuotaHistories is every account's windows' points since since, the
// accounts and windows in name order; provider and user, when given, pick
// one provider's, or one account's.
func QuotaHistories(since time.Time, provider, user string) []QuotaHistory {
	h, err := filememo.Read("quota-history", quotaHistPath(), parseQuotaHist)
	if err != nil {
		return []QuotaHistory{}
	}
	out := []QuotaHistory{}
	for _, key := range slices.Sorted(maps.Keys(h)) {
		p, u, _ := strings.Cut(key, "|")
		if provider != "" && p != provider || user != "" && u != strings.ToLower(user) {
			continue
		}
		a := QuotaHistory{Provider: p, User: u, Lines: []QuotaLine{}}
		for _, name := range slices.Sorted(maps.Keys(h[key])) {
			pts := h[key][name]
			i, _ := slices.BinarySearchFunc(pts, since, func(p QuotaPoint, t time.Time) int { return p.At.Compare(t) })
			if i > 0 {
				i-- // the one before, so a line reaches the range's edge
			}
			if i < len(pts) {
				a.Lines = append(a.Lines, QuotaLine{Name: name, Points: slices.Clone(pts[i:])})
			}
		}
		if len(a.Lines) > 0 {
			out = append(out, a)
		}
	}
	return out
}

// QuotaHistorySince is the start of a range days long (as a query gives
// it) to now: all that is kept when not a number of days.
func QuotaHistorySince(days string, now time.Time) time.Time {
	n, err := strconv.ParseFloat(days, 64)
	if err != nil || n <= 0 || n*24*float64(time.Hour) > float64(quotaHistKept) {
		return now.Add(-quotaHistKept)
	}
	return now.Add(-time.Duration(n * 24 * float64(time.Hour)))
}
