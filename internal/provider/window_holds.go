package provider

// What a whole subscription window holds, as the Usage page's account
// cards say beside its share used: what magpie routed through the account
// since the window began, over the share the vendor says is used. Package
// usage reckons it (WithWindowHolds), from its log; here are the figures and
// the window's bounds.

import (
	"slices"
	"strings"
	"time"
)

// WindowRouted is what magpie itself routed through an account in a window
// up to when the share was read. Kept both inside WindowHolds and on
// QuotaWindow.Routed so the card can still show actual gateway consumption
// even when the whole window cannot be scaled up (e.g. under HoldsFloor or
// when the window started before the log).
type WindowRouted struct {
	Calls       int       `json:"calls"`
	DirectCalls int       `json:"directCalls,omitempty"`
	Tokens      int64     `json:"tokens"`
	CacheRead   int64     `json:"cacheRead,omitempty"`
	CacheWrite  int64     `json:"cacheWrite,omitempty"`
	Cost        float64   `json:"cost,omitempty"`
	Priced      bool      `json:"priced,omitempty"`
	Since       time.Time `json:"since,omitempty"`
}

// WindowHolds is a window's whole allowance reckoned from magpie's own
// calls: Tokens of input and output (cache traffic aside, as the Usage
// page counts tokens) and, when every call's model has an API list price,
// Cost at those prices (cache reads and writes at the vendor's own rates).
// Routed is what magpie routed through the account in the window so far,
// up to when the share was read, and Used that share. Delta is true when
// reckoned from an in-window sampling delta rather than from window start.
// A call made with the account outside magpie is in Used but not in Routed:
// Outside is the points of Used the window's readings show were used so
// (another person's, another computer's), left out of the share the whole
// is reckoned from, 0 when they show none. What can't be told apart in them
// isn't in it, and the estimate is then lower than the window really holds;
// Low is true where there was enough use elsewhere, or some beside
// magpie's calls, for that to be likely.
type WindowHolds struct {
	Tokens int64        `json:"tokens"`
	Cost   float64      `json:"cost,omitempty"`
	Priced bool         `json:"priced"`
	Used   float64      `json:"used"`
	Delta  bool         `json:"delta,omitempty"`
	Routed WindowRouted `json:"routed"`
	Since  time.Time    `json:"since"`
	// Outside is 0 or Low false in an estimate that needed neither
	Outside float64 `json:"outside,omitempty"`
	Low     bool    `json:"low,omitempty"`
}

// WindowSpend is a window's whole in money where its vendor tells only a
// share used (chen on Discord: OpenCode Go's and Command Code's plans):
// what magpie spent through the account at API prices, over how far the
// share fell meanwhile, read between the window's kept readings
// (QuotaHistories) since it last started again. A stretch in which the
// share fell with no call of magpie's was use outside magpie (Outside),
// and is left out rather than taken for magpie's; one in which magpie
// spent and the share didn't move yet carries its spend on to the next
// fall. Cost is the window's whole at those prices, PerM what a million
// tokens (input and output) of the calls it was read from cost, and Sure
// how far it is borne out: "measured" when magpie alone used the window
// up, "high" when the fall follows the spend closely (R2 at least 0.95)
// over 10 points or more, else "medium". Where it isn't borne out at all,
// there is none, and SpendWhy says why.
type WindowSpend struct {
	Cost     float64   `json:"cost"`
	PerM     float64   `json:"perM,omitempty"`
	Used     float64   `json:"used"`              // points of the share magpie's spend explains
	Outside  float64   `json:"outside,omitempty"` // points it fell with no call of magpie's
	Readings int       `json:"readings"`
	Calls    int       `json:"calls"`
	R2       float64   `json:"r2"`
	Sure     string    `json:"sure"`
	Since    time.Time `json:"since"` // the first reading it was read from
}

// Why a window's spend isn't told (QuotaWindow.SpendWhy).
const (
	SpendShort    = "short"    // a window of a few hours: its share comes back as it goes
	SpendFew      = "few"      // too few readings since it started again
	SpendStill    = "still"    // the share moved too little
	SpendOutside  = "outside"  // too much of the fall was use outside magpie
	SpendUnsteady = "unsteady" // the fall doesn't follow magpie's spend
	SpendUnpriced = "unpriced" // a call of magpie's through it has no API price
)

// HoldsFloor is the least share used a window's whole is reckoned from:
// below it a percent the vendor rounds is too coarse to scale up.
const HoldsFloor = 5.0

// Why a window's whole isn't told (QuotaWindow.HoldsWhy), for the GUI to
// say "not enough data" and why rather than leave it out (#2045).
const (
	HoldsLow        = "low"     // under HoldsFloor used
	HoldsNoClock    = "clock"   // no reset clock, so no known start
	HoldsNoSpan     = "span"    // a reset clock but no length, so no known start
	HoldsBeforeLog  = "log"     // began before magpie's log does
	HoldsNoneRouted = "none"    // magpie routed nothing it counts in it
	HoldsCredits    = "credits" // a call in it may have been paid from credits
	HoldsOutside    = "outside" // used outside magpie too, and too little by magpie alone to tell it from
)

// Bounds is when w, read at readAt, began and ends: its reset, and that
// less how long it runs; a month's window began on the same day a month
// before. ok is false when either isn't known.
func (w QuotaWindow) Bounds(readAt time.Time) (start, end time.Time, ok bool) {
	switch {
	case w.ResetsAt != nil:
		end = *w.ResetsAt
	case w.ResetSecs > 0:
		end = readAt.Add(time.Duration(w.ResetSecs) * time.Second)
	default:
		return time.Time{}, time.Time{}, false
	}
	span := windowSpan(w)
	if span <= 0 {
		return time.Time{}, time.Time{}, false
	}
	if span == 30*24*time.Hour {
		return end.AddDate(0, -1, 0), end, true
	}
	return end.Add(-span), end, true
}

// WindowSpan is how long w runs, from its Span or name; 0 when unknown.
func WindowSpan(w QuotaWindow) time.Duration { return windowSpan(w) }

// Counts is whether a call to model counts against w: every model, or
// only the ones its scope names ("opus", a plugin's list).
func (w QuotaWindow) Counts(model string) bool {
	return Limit{Model: w.Model, matches: w.matches}.applies(strings.ToLower(model))
}

// PoolWindow is whether w is one of an Antigravity pool's own windows
// ("Gemini" · 5 hours, · 7 days), the allowance its models share, not a
// model's own window drawing on it.
func (w QuotaWindow) PoolWindow() bool { return w.Pool != "" && w.Family == "" }

// LineName is the name w's readings are kept under (quota-history.json)
// and its line drawn by: a pool's window with its pool's name before its
// own ("Gemini · 5 hours"), as every pool has a "5 hours".
func (w QuotaWindow) LineName() string {
	if w.Pool != "" {
		return w.Pool + " · " + w.Name
	}
	return w.Name
}

// CountsIn is whether a call to model counts against w, one of ws, the
// windows of its account's card: a pool's window counts its models' calls
// (PoolMembers), by the model's own id or the one its effort word is a
// level of (gemini-3.8-flash is gemini-3.8-flash-medium's); any other as
// Counts says.
func (w QuotaWindow) CountsIn(ws []QuotaWindow, model string) bool {
	if !w.PoolWindow() {
		return w.Counts(model)
	}
	m := strings.ToLower(strings.TrimSpace(model))
	if m == "" {
		return false
	}
	for _, o := range PoolMembers(ws, w) {
		id := strings.ToLower(o.Model)
		if id == m || strings.ToLower(EffortFamily(id)) == m || EffortFamily(m) == EffortFamily(id) {
			return true
		}
	}
	// Fallback for newly rolled-out models (e.g. gemini-4-neon-high from agy
	// CLI) on a generic family pool ("Gemini", "Claude & GPT") when no other
	// pool in ws explicitly lists the model.
	if !versioned(w.Pool) && poolMatchesFamilyWord(w.Pool, m) {
		for _, other := range ws {
			if !other.PoolWindow() || other.Pool == w.Pool {
				continue
			}
			for _, o := range PoolMembers(ws, other) {
				id := strings.ToLower(o.Model)
				if id == m || strings.ToLower(EffortFamily(id)) == m || EffortFamily(m) == EffortFamily(id) {
					return false
				}
			}
		}
		return true
	}
	return false
}

func poolMatchesFamilyWord(pool, model string) bool {
	words := strings.FieldsFunc(strings.ToLower(pool), func(r rune) bool { return r == ' ' || r == '&' })
	for _, word := range words {
		if len(word) < 3 {
			continue
		}
		if model == word || strings.HasPrefix(model, word+"-") || strings.HasPrefix(model, word+"_") || strings.HasPrefix(model, word+".") {
			return true
		}
	}
	return false
}

// PoolMembers are the per-model windows among ws whose models draw on
// pool window w's allowance: the ones its pool's name was given to
// (googleAccount.pools), else, when none was (a pool read with only its
// 7 days, as an Antigravity Starter plan's), the ones of a family its
// name says ("Claude & GPT": Claude, GPT-OSS) and no other pool took. A
// pool named for one model ("Gemini 4 Argon") has only the models it was
// given.
func PoolMembers(ws []QuotaWindow, w QuotaWindow) []QuotaWindow {
	var given, family []QuotaWindow
	words := strings.FieldsFunc(strings.ToLower(w.Pool), func(r rune) bool { return r == ' ' || r == '&' })
	for _, o := range ws {
		if o.Family == "" || o.Model == "" {
			continue
		}
		if o.Pool == w.Pool {
			given = append(given, o)
			continue
		}
		f, _, _ := strings.Cut(strings.ToLower(o.Family), "-")
		if o.Pool == "" && !versioned(w.Pool) && f != "" && slices.Contains(words, f) {
			family = append(family, o)
		}
	}
	if len(given) > 0 {
		return given
	}
	return family
}
