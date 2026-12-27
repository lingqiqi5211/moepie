package gui

import (
	"net/http"
	"sort"
	"strings"
	"sync"
	"time"

	"github.com/yetone/magpie/internal/catalog"
	"github.com/yetone/magpie/internal/provider"
	"github.com/yetone/magpie/internal/settings"
	"github.com/yetone/magpie/internal/usage"
)

// groupSaving is what a routing group's calls of the last seven days
// cost, beside what the same calls would have cost on its priciest
// member alone: what routing among its members saved, which a group's
// card on the Routing page says (Ramp's router.com shows its users the
// same sum). Both are at list prices, a plan's calls too, as the Usage
// page prices them; a call whose price magpie doesn't know is in
// neither, only counted, and one of no tokens (cancelled, refused) is
// not a call.
type groupSaving struct {
	Cost  float64 `json:"cost"`  // what its priced calls cost
	Alone float64 `json:"alone"` // the same calls at Member's price
	// Member is the priciest of its members now, "provider/model", which
	// Alone is priced at, but for a call on a model that was dearer than
	// it (dear.weigh)
	Member   string `json:"member"`
	Calls    int    `json:"calls"`              // its calls priced
	Unpriced int    `json:"unpriced,omitempty"` // its calls of no known price
	// Own are the calls weighed at their own model's price, dearer than
	// Member's was (dear.weigh): Alone has them at what they cost
	Own int `json:"own,omitempty"`
	dearerCalls
}

// dearerCalls are the calls that cost more than they would have on the
// priciest member, and by how much: a member of a lower output price can
// read its cache at a higher one, so a long turn that is nearly all cached
// input costs more on it. What they lost is in Alone less Cost already;
// said apart, a day or a period that saved nothing says why.
type dearerCalls struct {
	MoreCalls int     `json:"moreCalls,omitempty"`
	More      float64 `json:"more,omitempty"`
	// MoreInput says the uncached input of some cost more too, so their
	// cached input isn't the whole of it
	MoreInput bool `json:"moreInput,omitempty"`
}

func (m *dearerCalls) tally(o dearerCalls) {
	m.MoreCalls += o.MoreCalls
	m.More += o.More
	m.MoreInput = m.MoreInput || o.MoreInput
}

// savingsKept is how long one reading of the week is answered again: the
// page asks each time it draws the groups, and a new call or two moves the
// sum by cents.
const savingsKept = time.Minute

var savings struct {
	sync.Mutex
	at  time.Time
	out map[string]groupSaving
}

// groupSavings is groupSaving for every group with a call in the week and
// two or more members of a known price, by id.
func groupSavings(now time.Time) map[string]groupSaving {
	savings.Lock()
	defer savings.Unlock()
	if savings.out != nil && now.Sub(savings.at) >= 0 && now.Sub(savings.at) < savingsKept {
		return savings.out
	}
	out := sumSavings(usage.Week.Since(now), dearMembers(now), nil)
	savings.at, savings.out = now, out
	return out
}

// dear is a group's priciest member, "provider/model", at its price now.
type dear struct {
	member string
	price  catalog.Price
	name   string // the group's name
}

// weigh is what call r, priced at p, would have cost alone: on the group's
// priciest member, or at its own price when that is the dearer list price at
// the call's hour and prompt size, own true. A dear model since taken out of
// the group, or a call past a price step the priciest member has none of, was
// weighed against the cheaper one: each such call counted as a loss, and all
// time said less was saved than the last 30 days (iTialx on X, 12-24). A call
// on a model of no dearer a list price is weighed against the priciest
// whatever it cost, and more than that is a loss still (lost).
func (d dear) weigh(r usage.Record, p catalog.Price) (alone float64, own bool) {
	prompt := r.Input + r.CacheRead + r.CacheWrite
	if r.OwnCost == nil && pricier(p.In(r.Time).At(prompt), d.price.In(r.Time).At(prompt)) {
		return r.CostAt(p), true
	}
	return r.CostAt(d.price), false
}

// lost is a call that cost more at p than the alone weigh gave it, as one
// of dearerCalls; none for any other. Its output cost no more (pricier
// ranks by it), so its input did: the cached part of it alone when the
// rest of the call comes to no more than on the priciest.
func (d dear) lost(r usage.Record, p catalog.Price, cost, alone float64) dearerCalls {
	if cost-alone < 1e-9 {
		return dearerCalls{} // the same sum, but for how it was added
	}
	prompt := r.Input + r.CacheRead + r.CacheWrite
	a, b := p.In(r.Time).At(prompt), d.price.In(r.Time).At(prompt)
	fresh := float64(r.Input)*(a.Input-b.Input) + float64(r.Output)*(a.Output-b.Output)
	return dearerCalls{MoreCalls: 1, More: cost - alone, MoreInput: fresh > 0}
}

// dearMembers is the priciest member of each group with two or more
// members of a known price, by its price now, by the group's id.
func dearMembers(now time.Time) map[string]dear {
	set := settings.Shared()
	dearest := map[string]dear{}
	for _, g := range provider.Groups() {
		_, ms, ok := provider.FindGroup(g.Ref())
		if !ok {
			continue
		}
		priced, best := 0, dear{}
		seen := map[string]bool{}
		for _, m := range ms {
			key := m.Provider.ID + "/" + m.Model
			if seen[key] {
				continue
			}
			seen[key] = true
			pr, ok := m.Provider.PriceAt(set, m.Model, now)
			if !ok || pr.Input == 0 && pr.Output == 0 {
				continue // free, or no price: nothing to weigh
			}
			priced++
			if priced == 1 || pricier(pr, best.price) {
				best = dear{member: m.ID, price: pr}
				if len(m.Path) > 0 {
					best.member = m.Path[len(m.Path)-1]
				}
			}
		}
		if priced >= 2 {
			best.name = g.Name
			dearest[g.ID] = best
		}
	}
	return dearest
}

// sumSavings is groupSaving of each group in dearest for its calls since
// then; each call it counts is given to each, if it is not nil, too: a
// priced one with its price, cost and alone, one of no known price with
// none (p nil).
func sumSavings(since time.Time, dearest map[string]dear, each func(id string, r usage.Record, p *catalog.Price, cost, alone float64)) map[string]groupSaving {
	out := map[string]groupSaving{}
	if len(dearest) == 0 {
		return out
	}
	price := usage.Pricer()
	usage.Visit(since, func(r usage.Record) {
		if r.HandedOn || r.IsRejected() || r.Input+r.Output+r.CacheRead+r.CacheWrite == 0 {
			// a try another took over, one never sent, or one that
			// spent nothing (cancelled, refused): no call to weigh
			return
		}
		id, ok := savingGroupOf(r.Requested)
		d, dear := dearest[id]
		if !ok || !dear {
			return
		}
		s := out[id]
		s.Member = d.member
		if p := price(r); p != nil {
			cost := r.CostAt(*p)
			alone, own := d.weigh(r, *p)
			if own {
				s.Own++
			}
			s.tally(d.lost(r, *p, cost, alone))
			s.Calls++
			s.Cost += cost
			s.Alone += alone
			if each != nil {
				each(id, r, p, cost, alone)
			}
		} else {
			s.Unpriced++
			if each != nil {
				each(id, r, nil, 0, 0)
			}
		}
		out[id] = s
	})
	return out
}

// routingSaving is what every routing group saved over a period, summed:
// what the window's sidebar, the tray panel and the top of the Routing
// groups page say in large type, so what routing is worth is seen as
// magpie opens. Each group is weighed against its own priciest member,
// as its card is (groupSaving).
type routingSaving struct {
	Period   string  `json:"period"`
	Cost     float64 `json:"cost"`
	Alone    float64 `json:"alone"`
	Calls    int     `json:"calls"`
	Unpriced int     `json:"unpriced,omitempty"`
	dearerCalls
	// Groups are those with a priced call, the most saved first
	Groups []groupSaved `json:"groups"`
	// Days are each day of the period, the oldest first: from the first
	// day with a call for all of it. A day of no call is in it, at 0
	Days []daySaved `json:"days"`
}

type groupSaved struct {
	ID   string `json:"id"`
	Name string `json:"name"`
	groupSaving
	// Daily is the group's own [cost, alone] on each of the period's Days,
	// in their order: the line drawn beside its name and in the chart
	// when it is picked
	Daily [][2]float64 `json:"daily"`
}

type daySaved struct {
	Day   string  `json:"day"` // YYYY-MM-DD, the computer's own day
	Cost  float64 `json:"cost"`
	Alone float64 `json:"alone"`
	// Input says some call of the day cost more than Alone has it at for
	// its uncached input too (dearerCalls.MoreInput): a day whose Cost is
	// over its Alone is so because of cached input alone without it
	Input bool `json:"input,omitempty"`
}

var routingSaved struct {
	sync.Mutex
	at    map[usage.Period]time.Time
	out   map[usage.Period]routingSaving
	proof map[usage.Period]map[string]*savedProof // by group id
}

// savedPeriod is the period the request asks for: 7d, 30d or all, and
// 30d for anything else.
func savedPeriod(q string) usage.Period {
	switch p := usage.Period(q); p {
	case usage.Week, usage.Month, usage.All:
		return p
	}
	return usage.Month
}

// routingSavings is routingSaving over p as of now, read again at most
// once a minute (savingsKept).
func routingSavings(now time.Time, p usage.Period) routingSaving {
	routingSaved.Lock()
	defer routingSaved.Unlock()
	out, _ := savedLocked(now, p)
	return out
}

// savedLocked is routingSavings with routingSaved held, and the evidence
// of each group's figure from the same reading (savedProof).
func savedLocked(now time.Time, p usage.Period) (routingSaving, map[string]*savedProof) {
	if out, ok := routingSaved.out[p]; ok {
		if at := routingSaved.at[p]; now.Sub(at) >= 0 && now.Sub(at) < savingsKept {
			return out, routingSaved.proof[p]
		}
	}
	since := p.Since(now)
	dearest := dearMembers(now)
	days := map[string]*daySaved{}
	byGroup := map[string]map[string]*[2]float64{} // id → day → [cost, alone]
	proofs := map[string]*savedProof{}
	first := ""
	per := sumSavings(since, dearest, func(id string, r usage.Record, pr *catalog.Price, cost, alone float64) {
		proofs[id] = proofs[id].add(r, pr, cost, alone)
		if pr == nil {
			return
		}
		day := r.Time.In(now.Location()).Format(time.DateOnly)
		d := days[day]
		if d == nil {
			d = &daySaved{Day: day}
			days[day] = d
		}
		d.Cost += cost
		d.Alone += alone
		d.Input = d.Input || dearest[id].lost(r, *pr, cost, alone).MoreInput
		g := byGroup[id]
		if g == nil {
			g = map[string]*[2]float64{}
			byGroup[id] = g
		}
		gd := g[day]
		if gd == nil {
			gd = &[2]float64{}
			g[day] = gd
		}
		gd[0] += cost
		gd[1] += alone
		if first == "" || day < first {
			first = day
		}
	})
	out := routingSaving{Period: string(p), Groups: []groupSaved{}, Days: []daySaved{}}
	for id, s := range per {
		if pr := proofs[id]; pr != nil {
			pr.done(id, p, dearest[id], s)
		}
		out.Cost += s.Cost
		out.Alone += s.Alone
		out.Calls += s.Calls
		out.Unpriced += s.Unpriced
		out.tally(s.dearerCalls)
		if s.Calls > 0 {
			out.Groups = append(out.Groups, groupSaved{ID: id, Name: dearest[id].name, groupSaving: s})
		}
	}
	sort.Slice(out.Groups, func(i, j int) bool {
		a, b := out.Groups[i], out.Groups[j]
		if sa, sb := a.Alone-a.Cost, b.Alone-b.Cost; sa != sb {
			return sa > sb
		}
		return a.ID < b.ID
	})
	// every day from the period's first (all: the first with a call) to
	// today, so the line is drawn over time, not over the days of calls
	start := first
	if !since.IsZero() {
		start = since.In(now.Location()).Format(time.DateOnly)
	}
	if start != "" {
		at, err := time.ParseInLocation(time.DateOnly, start, now.Location())
		today := now.Format(time.DateOnly)
		for ; err == nil; at = at.AddDate(0, 0, 1) {
			day := at.Format(time.DateOnly)
			if day > today {
				break
			}
			if d := days[day]; d != nil {
				out.Days = append(out.Days, *d)
			} else {
				out.Days = append(out.Days, daySaved{Day: day})
			}
		}
	}
	for i := range out.Groups {
		g := &out.Groups[i]
		g.Daily = make([][2]float64, len(out.Days))
		for j, d := range out.Days {
			if v := byGroup[g.ID][d.Day]; v != nil {
				g.Daily[j] = *v
			}
		}
	}
	if routingSaved.out == nil {
		routingSaved.at = map[usage.Period]time.Time{}
		routingSaved.out = map[usage.Period]routingSaving{}
		routingSaved.proof = map[usage.Period]map[string]*savedProof{}
	}
	routingSaved.at[p], routingSaved.out[p], routingSaved.proof[p] = now, out, proofs
	return out, proofs
}

// pricier is whether a costs more than b: by output, which a turn's
// price mostly is once its cache is warm, then by input.
func pricier(a, b catalog.Price) bool {
	if a.Output != b.Output {
		return a.Output > b.Output
	}
	return a.Input > b.Input
}

// routeDear is dearMembers kept a minute for the Routing page's trace,
// priced on every poll, a second or two apart (routeAlone).
var routeDear struct {
	sync.Mutex
	at  time.Time
	m   map[string]dear
	own *ownPrices // made with m
}

// ownPrices prices the calls routeAlone weighs, one usage.Pricer kept as
// long as the members' prices they are weighed against: it reads the
// settings as it is made.
type ownPrices struct {
	sync.Mutex
	of func(usage.Record) *catalog.Price
}

func (o *ownPrices) price(r usage.Record) *catalog.Price {
	o.Lock()
	defer o.Unlock()
	if o.of == nil {
		o.of = usage.Pricer()
	}
	return o.of(r)
}

func dearNow(now time.Time) map[string]dear {
	m, _ := dearOwnNow(now)
	return m
}

func dearOwnNow(now time.Time) (map[string]dear, *ownPrices) {
	routeDear.Lock()
	m, at, own := routeDear.m, routeDear.at, routeDear.own
	routeDear.Unlock()
	if m != nil && own != nil && !now.Before(at) && now.Sub(at) < time.Minute {
		return m, own
	}
	m, own = dearMembers(now), &ownPrices{} // read outside the lock: it reads settings and every group
	routeDear.Lock()
	routeDear.m, routeDear.at, routeDear.own = m, now, own
	routeDear.Unlock()
	return m, own
}

// routeAlone is what a route's calls would have cost on the priciest
// member of the group its model asked for, each call's own tokens at that
// member's price, or its own when that was dearer, as the groups' savings
// weigh them (sumSavings, dear.weigh): the Routing stage's coin is what it
// saved, this less its cost. 0 for a route that asked for no group of two
// priced members, or with a call of no known price.
func routeAlone(model string, recs []usage.Record, unpriced int) float64 {
	if unpriced > 0 || len(recs) == 0 {
		return 0
	}
	id, ok := savingGroupOf(model)
	if !ok {
		return 0
	}
	dearest, own := dearOwnNow(time.Now())
	d, ok := dearest[id]
	if !ok {
		return 0
	}
	sum := 0.0
	for _, r := range recs {
		// its own price unknown here (its provider renamed since): as if
		// it were no dearer
		p := own.price(r)
		if p == nil {
			p = &catalog.Price{}
		}
		alone, _ := d.weigh(r, *p)
		sum += alone
	}
	return sum
}

// savingGroupOf is the group id a call asked for, as the gateway logs it
// (group/<id>, a found group's auto/<model>), with the reasoning level an
// agent put after it (":high") and Claude Code's [1m] taken off.
func savingGroupOf(req string) (string, bool) {
	id, ok := provider.GroupIDOf(req)
	if !ok {
		return "", false
	}
	if i := strings.LastIndexByte(id, ':'); i > 0 {
		id = id[:i]
	}
	return id, id != ""
}

func groupSavingsRoutes(mux *http.ServeMux) {
	mux.HandleFunc("GET /api/groups/savings", func(rw http.ResponseWriter, r *http.Request) {
		writeJSON(rw, groupSavings(usage.Clock()))
	})
	mux.HandleFunc("GET /api/groups/saved", func(rw http.ResponseWriter, r *http.Request) {
		writeJSON(rw, routingSavings(usage.Clock(), savedPeriod(r.URL.Query().Get("period"))))
	})
	mux.HandleFunc("GET /api/groups/saved/proof", func(rw http.ResponseWriter, r *http.Request) {
		q := r.URL.Query()
		pr, ok := savedProofOf(usage.Clock(), savedPeriod(q.Get("period")), q.Get("group"))
		if !ok {
			http.Error(rw, "no such group's savings in the period", http.StatusNotFound)
			return
		}
		writeJSON(rw, pr)
	})
}
