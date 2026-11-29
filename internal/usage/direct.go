package usage

import (
	"slices"
	"sort"
	"time"

	"github.com/yetone/magpie/internal/provider"
	"github.com/yetone/magpie/internal/sessions"
)

// Direct is a period's calls the agents made on their own, which the gateway
// never saw: those their session files record (Codex, Claude Code, Claude
// Desktop…), summed up as Summarize sums the gateway's, by agent, model and
// account. The Usage page's Requests tab and the tray panel count them
// beside the gateway's; magpie usage and the TUI show them in a part of
// their own (Kumo31 on Discord: Codex used outside magpie was on the
// window's Usage tab but not in magpie usage).
func Direct(p Period) Summary {
	now := Clock()
	return direct(p, now, directRows(p, now))
}

// DirectIn is Direct with the period's days and timeline buckets in zone
// (nil is this computer's), with Series and OverviewMetrics populated for
// the Usage Overview page.
func DirectIn(p Period, zone *time.Location) Summary {
	if zone == nil {
		zone = time.Local
	}
	now := Clock().In(zone)
	return directWithTimeline(p, now, directRows(p, now), true)
}

// SummarizeWithDirectIn is SummarizeTopIn merged with DirectIn at one moment
// so the Overview page can show gateway + direct local-session usage together
// without double-counting calls already seen by the gateway.
func SummarizeWithDirectIn(p Period, n int, zone *time.Location) Summary {
	if zone == nil {
		zone = time.Local
	}
	now := Clock().In(zone)
	gw := topSummary(p, now, n)
	dir := directWithTimeline(p, now, directRows(p, now), true)
	return mergeSummaries(gw, dir, p, now)
}

// Summaries is Summarize(p) and Direct(p) asked at one moment, for a page
// that shows the two together: asked one after the other, midnight could
// fall between them and set one day's calls through magpie beside the next
// day's calls not through it. The gateway's sessions are its top
// summaryCacheSessions (SummarizeTop), of its SessionCount: a page lists a
// few, and the summary of a long history is then kept rather than worked
// out again.
func Summaries(p Period) (Summary, Summary) {
	now := Clock()
	return topSummary(p, now, summaryCacheSessions), direct(p, now, directRows(p, now))
}

// directRows are the rows of LedgerOfAt(p, Filter{}, now) that Direct sums,
// the calls the agents' session files record that the gateway did not see,
// worked out without the rest: the gateway's own calls are only matched
// against them, from the blocks of the ledger's index as they are, not each
// made into a priced row. Over a long history (Vantiboo1ean, ~750k
// requests) those were most of the TUI's and magpie usage's wait.
func directRows(p Period, now time.Time) []Row {
	return directRowsSince(p.Since(now), p.Until(now), readLogSnapshot())
}

// directRowsSince returns the deduplicated local session-file rows in
// [since, until) using snapshot's gateway blocks so callers that already hold
// the snapshot (such as WithWindowHolds) do not re-read usage.jsonl.
func directRowsSince(since, until time.Time, snapshot *logSnapshot) []Row {
	reader := LogCalls
	if reader == nil {
		reader = sessions.Calls
	}
	logs, others := reader(since), sharedRecords(since)
	matched := map[int]bool{}
	actors := map[int]string{}
	_, _, compactions := duplicateCodexCalls(logs)
	if len(logs) > 0 {
		local := &rowChunk{}
		for i, c := range logs {
			r := logRecord(c)
			r.Agent = c.Agent
			local.add(Row{Record: r, Source: "log", codexActor: codexActor(c)}, c.Msg, int64(i), c.Error != "")
		}
		var gateways []*rowChunk
		if snapshot != nil {
			for _, b := range snapshot.blocks {
				if !since.IsZero() && b.Latest.Before(since.Add(-24*time.Hour)) {
					continue
				}
				if c := b.unpack(); c != nil {
					gateways = append(gateways, c)
				}
			}
		}
		duplicates := foldCodexRows([]*rowChunk{local})
		pairs, _ := codexChunkResponsePairs(gateways, []*rowChunk{local}, duplicates)
		for ref := range matchedBlocks(gateways, []*rowChunk{local}, duplicates, pairs, since, false).all() {
			matched[ref.Index] = true
		}
		for ref := range duplicates.all() {
			matched[ref.Index] = true
		}
		for i, call := range logs {
			if i < local.codexActors.len() && local.codexActors.at(i) != call.ThreadID {
				actors[i] = local.codexActors.at(i)
			}
		}
	}
	rows, _, _, _ := ledgerMatched(since, until, Filter{}, nil, logs, others, matched, nil, actors, compactions)
	return rows
}

func direct(p Period, now time.Time, rows []Row) Summary {
	return directWithTimeline(p, now, rows, false)
}

func directWithTimeline(p Period, now time.Time, rows []Row, withSeries bool) Summary {
	from, until := p.Since(now), p.Until(now)
	var first time.Time
	for _, r := range rows {
		if r.Source != "log" || r.IsRejected() || r.Time.Before(from) || after(until, r.Time) {
			continue
		}
		if first.IsZero() || r.Time.Before(first) {
			first = r.Time
		}
	}
	s := Summary{Period: p.shown(), Since: from, Bucket: "day", Agents: []Group{}, Models: []Group{}, ProviderKeys: []Group{}, Accounts: []Group{}, CallerKeys: []Group{}, Sessions: []Group{}, Series: []Point{}}
	if withSeries {
		s.Since, s.Bucket, s.Series = timeline(p, now, first)
	}
	agents, models, accounts, sessMap := map[string]*Group{}, map[string]*Group{}, map[string]*Group{}, map[string]*Group{}
	priceOf := Pricer()
	put := func(m map[string]*Group, k string, g Group, r Row) *Group {
		if m[k] == nil {
			m[k] = &g
		}
		m[k].addRow(r)
		return m[k]
	}
	alias := provider.UsageAlias() // each row priced by its own id already
	for _, r := range rows {
		if r.Source != "log" || r.IsRejected() || r.Time.Before(from) || after(until, r.Time) {
			continue
		}
		t := r.Time.In(now.Location())
		if withSeries && t.Before(s.Since) {
			continue
		}
		pr := priceOf(r.Record)
		s.Totals.addRow(r)
		s.OverviewMetrics.addOverview(r.Record, pr)
		if withSeries {
			if i := bucketIndex(s.Bucket, s.Since, t); i >= 0 && i < len(s.Series) {
				s.Series[i].Totals.addRow(r)
			}
		}
		id := ReportedAs(r.Agent)
		put(agents, id, Group{ID: id}, r).OverviewMetrics.addOverview(r.Record, pr)
		model := r.Model
		if alias != nil {
			model = alias(model)
		}
		put(models, r.Provider+"/"+model, Group{ID: r.Provider + "/" + model, Provider: r.Provider, Model: model}, r).OverviewMetrics.addOverview(r.Record, pr)
		if who := r.Account(); who != "" {
			put(accounts, r.Provider+"@"+who, Group{ID: r.Provider + "@" + who, Provider: r.Provider, Account: who}, r).OverviewMetrics.addOverview(r.Record, pr)
		}
		if r.Session != "" {
			put(sessMap, id+"|"+r.Session, Group{ID: r.Session, Agent: id}, r)
		}
	}
	s.OverviewMetrics.finalizePercentiles()
	list := func(m map[string]*Group) []Group {
		gs := []Group{}
		for _, g := range m {
			g.OverviewMetrics.finalizePercentiles()
			gs = append(gs, *g)
		}
		sort.SliceStable(gs, func(i, j int) bool {
			if a, b := gs[i].Tokens(), gs[j].Tokens(); a != b {
				return a > b
			}
			if gs[i].Calls != gs[j].Calls {
				return gs[i].Calls > gs[j].Calls
			}
			return gs[i].ID < gs[j].ID
		})
		return gs
	}
	s.Agents, s.Models, s.Accounts, s.Sessions = list(agents), list(models), list(accounts), list(sessMap)
	s.SessionCount = len(s.Sessions)
	return s
}

func mergeSummaries(gw, dir Summary, p Period, now time.Time) Summary {
	if dir.Calls == 0 {
		return gw
	}
	if gw.Calls == 0 {
		return dir
	}
	out := gw
	out.Totals.plus(&dir.Totals)
	out.OverviewMetrics.plusOverview(&dir.OverviewMetrics)
	out.Series = mergeSeries(gw, dir, p, now)
	if len(out.Series) > 0 && (out.Since.IsZero() || out.Series[0].Time.Before(out.Since)) {
		out.Since = out.Series[0].Time
	}
	out.Agents = mergeGroups(gw.Agents, dir.Agents)
	out.Models = mergeGroups(gw.Models, dir.Models)
	out.Accounts = mergeGroups(gw.Accounts, dir.Accounts)
	out.Sessions = mergeGroups(gw.Sessions, dir.Sessions)
	out.SessionCount = gw.SessionCount + dir.SessionCount
	return out
}

func mergeSeries(gw, dir Summary, p Period, now time.Time) []Point {
	if len(gw.Series) == len(dir.Series) && gw.Bucket == dir.Bucket && gw.Since.Equal(dir.Since) {
		out := slices.Clone(gw.Series)
		for i := range out {
			out[i].Totals.plus(&dir.Series[i].Totals)
		}
		return out
	}
	first := gw.Since
	if first.IsZero() || (!dir.Since.IsZero() && dir.Since.Before(first)) {
		first = dir.Since
	}
	since, bucket, pts := timeline(p, now, first)
	fold := func(src []Point) {
		for _, pt := range src {
			if pt.Calls == 0 && pt.Tokens() == 0 {
				continue
			}
			if idx := bucketIndex(bucket, since, pt.Time.In(now.Location())); idx >= 0 && idx < len(pts) {
				pts[idx].Totals.plus(&pt.Totals)
			}
		}
	}
	fold(gw.Series)
	fold(dir.Series)
	return pts
}

func mergeGroups(a, b []Group) []Group {
	by := make(map[string]*Group, len(a)+len(b))
	for _, g := range a {
		cp := g
		by[g.ID] = &cp
	}
	for _, g := range b {
		if cur := by[g.ID]; cur != nil {
			cur.Totals.plus(&g.Totals)
			cur.OverviewMetrics.plusOverview(&g.OverviewMetrics)
		} else {
			cp := g
			by[g.ID] = &cp
		}
	}
	out := make([]Group, 0, len(by))
	for _, g := range by {
		out = append(out, *g)
	}
	sort.SliceStable(out, func(i, j int) bool {
		if x, y := out[i].Tokens(), out[j].Tokens(); x != y {
			return x > y
		}
		if out[i].Calls != out[j].Calls {
			return out[i].Calls > out[j].Calls
		}
		return out[i].ID < out[j].ID
	})
	return out
}
