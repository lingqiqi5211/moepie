package contextops

import (
	"fmt"
	"math"
	"slices"
	"sort"
	"strings"
	"time"

	"github.com/yetone/magpie/internal/gateway"
	"github.com/yetone/magpie/internal/library"
	"github.com/yetone/magpie/internal/sessions"
)

const (
	defaultCtxWindow = 200_000
	maxAnomalies     = 100
	distillQuietAge  = 30 * time.Minute
)

// ReviewInput aggregates read-only snapshots from existing Moepie subsystems.
type ReviewInput struct {
	Days           int
	AgentFilter    string
	Now            time.Time
	Routes         []gateway.Route
	Sessions       []sessions.Session
	Calls          []sessions.Call
	Library        *library.View
	Instructions   *library.InstructionsView
	DistilledCount map[string]int // session ref ("agent:id") -> count of memories produced
}

// ReviewSummary holds top-level KPI metrics across the selected period.
type ReviewSummary struct {
	Sessions        int     `json:"sessions"`
	GatewayRequests int     `json:"gatewayRequests"`
	CacheHitRate    float64 `json:"cacheHitRate"`
	BaselineShare   float64 `json:"baselineShare"`
	Compacts        int     `json:"compacts"`
	Errors          int     `json:"errors"`
	AnomalyCount    int     `json:"anomalyCount"`
	PendingDistill  int     `json:"pendingDistill"`
}

// PartSummary aggregates one gateway prompt part across requests.
type PartSummary struct {
	Kind      string  `json:"kind"`
	AvgTokens int     `json:"avgTokens"`
	Share     float64 `json:"share"`
}

// SessionAnomaly flags a session that exhibits context bloat, compaction loops,
// tool error loops, or awaits memory distillation.
type SessionAnomaly struct {
	Agent         string    `json:"agent"`
	SessionID     string    `json:"sessionId"`
	Title         string    `json:"title"`
	Cwd           string    `json:"cwd,omitempty"`
	Model         string    `json:"model,omitempty"`
	Requests      int       `json:"requests"`
	Turns         int       `json:"turns"`
	PeakTokens    int       `json:"peakTokens"`
	Window        int       `json:"window"`
	PeakFill      float64   `json:"peakFill"`
	Compacts      int       `json:"compacts"`
	Errors        int       `json:"errors"`
	ResultsShare  float64   `json:"resultsShare"`
	Last          time.Time `json:"last"`
	Reasons       []string  `json:"reasons"`       // giant | compact_loop | error_loop | results_bloat | distill_pending
	DistillStatus string    `json:"distillStatus"` // done | pending | active | skipped
	MemoriesCount int       `json:"memoriesCount,omitempty"`
	Severity      int       `json:"severity"` // higher = more urgent
}

// AssetStat measures footprint vs observed activity for an instruction or skill.
type AssetStat struct {
	Kind         string   `json:"kind"` // instruction | skill
	Name         string   `json:"name"`
	Source       string   `json:"source,omitempty"`
	Agents       []string `json:"agents,omitempty"`
	EstTokens    int      `json:"estTokens"`
	DescChars    int      `json:"descChars,omitempty"`
	Hits         int      `json:"hits"`
	Flags        []string `json:"flags,omitempty"` // empty | oversized | unused | missing | gone | drift
	GoneAgents   []string `json:"goneAgents,omitempty"`
	PromptAppear int      `json:"promptAppear,omitempty"`
}

// ToolStat captures exposure vs usage and output expansion for a harness tool or MCP server.
type ToolStat struct {
	Agent         string  `json:"agent"`
	Name          string  `json:"name"`
	Server        string  `json:"server,omitempty"`
	IsMCP         bool    `json:"isMcp"`
	ToolCount     int     `json:"toolCount"`
	Exposures     int     `json:"exposures"`
	AvgDefTokens  int     `json:"avgDefTokens"`
	ResultCalls   int     `json:"resultCalls"`
	ResultTokens  int     `json:"resultTokens"`
	IdleExposure  bool    `json:"idleExposure,omitempty"`
	HeavyResults  bool    `json:"heavyResults,omitempty"`
	ResultsAvgTok int     `json:"resultsAvgTok,omitempty"`
	TotalDefWaste int64   `json:"totalDefWaste,omitempty"`
	ShareOfTools  float64 `json:"shareOfTools,omitempty"`
}

// AssetOverview groups cross-asset effectiveness tables.
type AssetOverview struct {
	Instructions []AssetStat `json:"instructions"`
	Skills       []AssetStat `json:"skills"`
	Tools        []ToolStat  `json:"tools"`
}

// ReviewReport is the complete payload returned by GET /api/context/review.
type ReviewReport struct {
	Days        int              `json:"days"`
	Agent       string           `json:"agent,omitempty"`
	GeneratedAt time.Time        `json:"generatedAt"`
	Summary     ReviewSummary    `json:"summary"`
	Parts       []PartSummary    `json:"parts"`
	Signals     []ContextSignal  `json:"signals"`
	Anomalies   []SessionAnomaly `json:"anomalies"`
	Assets      AssetOverview    `json:"assets"`
}

var reviewPartOrder = []string{
	gateway.PartSystem,
	gateway.PartTools,
	gateway.PartSkills,
	gateway.PartMemory,
	gateway.PartFiles,
	gateway.PartResults,
	gateway.PartChat,
}

func partTokensOf(p *gateway.Prompt, kinds ...string) int {
	if p == nil {
		return 0
	}
	total := 0
	for _, pt := range p.Parts {
		if slices.Contains(kinds, pt.Kind) {
			total += pt.Tokens
		}
	}
	return total
}

func routeSessionKey(r gateway.Route) string {
	if r.Session != "" {
		return r.Session
	}
	return r.Conv
}

func routeCacheRead(r gateway.Route) int {
	if len(r.Usage) == 0 {
		return 0
	}
	return r.Usage[len(r.Usage)-1].CacheRead
}

func isCompacted(prev, next int) bool {
	return prev >= 20_000 && next > 0 && next < prev*6/10
}

func intPercentile(xs []int, q float64) int {
	if len(xs) == 0 {
		return 0
	}
	cp := slices.Clone(xs)
	sort.Ints(cp)
	idx := int(math.Ceil(q*float64(len(cp)))) - 1
	if idx < 0 {
		idx = 0
	}
	if idx >= len(cp) {
		idx = len(cp) - 1
	}
	return cp[idx]
}

// BuildReview synthesizes gateway prompt traces, native sessions, calls, and
// library metadata into a unified cross-asset context review report.
func BuildReview(in ReviewInput) ReviewReport {
	days := in.Days
	if days <= 0 || days > 30 {
		days = 7
	}
	now := in.Now
	if now.IsZero() {
		now = time.Now()
	}
	cutoff := now.Add(-time.Duration(days) * 24 * time.Hour)
	filterAgent := strings.TrimSpace(in.AgentFilter)

	report := ReviewReport{
		Days:        days,
		Agent:       filterAgent,
		GeneratedAt: now.UTC(),
		Parts:       make([]PartSummary, 0, len(reviewPartOrder)),
		Signals:     []ContextSignal{},
		Anomalies:   []SessionAnomaly{},
		Assets: AssetOverview{
			Instructions: []AssetStat{},
			Skills:       []AssetStat{},
			Tools:        []ToolStat{},
		},
	}

	// Track per-agent metrics, per-session aggregates, and item/tool hits.
	type agentAcc struct {
		reqs          int
		calls         int
		errors        int
		compacts      int
		sessions      map[string]bool
		prompts       []int
		baselines     []int
		windows       []int
		cacheHitSum   int64
		cacheTokSum   int64
		resultsTokSum int64
		promptTokSum  int64
		heavyTools    map[string]int
		toolErrs      map[string]int
		toolCalls     map[string]int
	}
	type sessAcc struct {
		agent      string
		id         string
		title      string
		cwd        string
		model      string
		requests   int
		turns      int
		peak       int
		window     int
		compacts   int
		errors     int
		resultsTok int64
		promptTok  int64
		last       time.Time
		prevPrompt int
		hasGateway bool
		isSubagent bool
	}

	agents := map[string]*agentAcc{}
	getAgent := func(a string) *agentAcc {
		if a == "" {
			a = "other"
		}
		acc, ok := agents[a]
		if !ok {
			acc = &agentAcc{
				sessions:   map[string]bool{},
				heavyTools: map[string]int{},
				toolErrs:   map[string]int{},
				toolCalls:  map[string]int{},
			}
			agents[a] = acc
		}
		return acc
	}

	sessMap := map[string]*sessAcc{}
	getSess := func(agent, id string) *sessAcc {
		key := agent + ":" + id
		s, ok := sessMap[key]
		if !ok {
			s = &sessAcc{agent: agent, id: id}
			sessMap[key] = s
		}
		return s
	}

	toolMap := map[string]*toolAcc{}
	getTool := func(agent, name string) *toolAcc {
		key := agent + "\x00" + name
		t, ok := toolMap[key]
		if !ok {
			t = &toolAcc{agent: agent, name: name}
			toolMap[key] = t
		}
		return t
	}

	partSums := map[string]int64{}
	var totalPromptTokens int64
	var totalBaselineTokens int64
	var totalCacheRead int64
	var totalCacheDenom int64
	var totalPromptReqs int

	skillHits := map[string]int{}
	skillPromptAppear := map[string]int{}
	instrPromptAppear := map[string]int{}

	// 1. Seed native sessions within the range.
	for _, s := range in.Sessions {
		if filterAgent != "" && s.Agent != filterAgent {
			continue
		}
		if !s.Last.IsZero() && s.Last.Before(cutoff) {
			continue
		}
		acc := getSess(s.Agent, s.ID)
		if acc.title == "" {
			acc.title = s.Title
		}
		if acc.cwd == "" {
			acc.cwd = s.Cwd
		}
		if s.Last.After(acc.last) {
			acc.last = s.Last
		}
		if s.Output > 0 && acc.turns < 2 {
			acc.turns = 2
		}
		if s.ParentSession != "" {
			acc.isSubagent = true
		}
		getAgent(s.Agent).sessions[s.ID] = true
	}

	// 2. Fold native calls (gives accurate compaction & error counts even when bypassing gateway).
	seenCallSess := map[string]bool{}
	callsSorted := slices.Clone(in.Calls)
	sort.Slice(callsSorted, func(i, j int) bool { return callsSorted[i].Time.Before(callsSorted[j].Time) })
	for _, c := range callsSorted {
		if c.Time.Before(cutoff) {
			continue
		}
		if filterAgent != "" && c.Agent != filterAgent {
			continue
		}
		a := getAgent(c.Agent)
		a.calls++
		sid := c.Session
		if sid == "" {
			sid = c.ThreadID
		}
		if sid != "" {
			a.sessions[sid] = true
			seenCallSess[c.Agent+":"+sid] = true
		}
		if c.Error != "" {
			a.errors++
		}
		promptTok := c.Input + c.CacheRead + c.CacheWrite
		if promptTok > 0 {
			a.prompts = append(a.prompts, promptTok)
			if c.CacheRead > 0 || c.CacheWrite > 0 {
				a.cacheHitSum += int64(c.CacheRead)
				a.cacheTokSum += int64(promptTok)
			}
		}
		if sid == "" {
			continue
		}
		s := getSess(c.Agent, sid)
		s.requests++
		if c.Model != "" {
			s.model = c.Model
		}
		if c.Cwd != "" && s.cwd == "" {
			s.cwd = c.Cwd
		}
		if c.Time.After(s.last) {
			s.last = c.Time
		}
		if c.Error != "" {
			s.errors++
		}
		if promptTok > s.peak {
			s.peak = promptTok
		}
		if c.Compaction || (s.prevPrompt > 0 && isCompacted(s.prevPrompt, promptTok)) {
			s.compacts++
			a.compacts++
		}
		if promptTok > 0 {
			s.prevPrompt = promptTok
		}
	}

	// 3. Fold gateway routes (gives rich 7-part Prompt breakdown and tool exposure/result metrics).
	// Reset prevPrompt before scanning routes and skip request/error/compaction double-counting
	// for sessions already accounted for by native Calls in step 2.
	for _, sa := range sessMap {
		sa.prevPrompt = 0
	}
	routesSorted := slices.Clone(in.Routes)
	sort.Slice(routesSorted, func(i, j int) bool { return routesSorted[i].Time.Before(routesSorted[j].Time) })

	for _, r := range routesSorted {
		if !r.Time.IsZero() && r.Time.Before(cutoff) {
			continue
		}
		ag := r.Agent
		if ag == "" {
			ag = "other"
		}
		if filterAgent != "" && ag != filterAgent {
			continue
		}
		a := getAgent(ag)
		report.Summary.GatewayRequests++

		sid := routeSessionKey(r)
		alreadyCounted := sid != "" && seenCallSess[ag+":"+sid]
		if !alreadyCounted {
			a.calls++
		}

		failed := r.Status >= 400 || r.Error != ""
		if failed {
			if !alreadyCounted {
				a.errors++
			}
			report.Summary.Errors++
		}

		var sa *sessAcc
		if sid != "" {
			a.sessions[sid] = true
			sa = getSess(ag, sid)
			sa.hasGateway = true
			if !alreadyCounted {
				sa.requests++
			}
			if r.Model != "" {
				sa.model = r.Model
			}
			if r.Time.After(sa.last) {
				sa.last = r.Time
			}
			if failed && !alreadyCounted {
				sa.errors++
			}
		}

		p := r.Prompt
		if p == nil || p.Tokens <= 0 {
			continue
		}
		totalPromptReqs++
		a.reqs++
		a.prompts = append(a.prompts, p.Tokens)
		totalPromptTokens += int64(p.Tokens)
		a.promptTokSum += int64(p.Tokens)

		win := p.Window
		if win <= 0 {
			win = defaultCtxWindow
		}
		a.windows = append(a.windows, win)

		base := partTokensOf(p, gateway.PartSystem, gateway.PartTools, gateway.PartSkills, gateway.PartMemory)
		a.baselines = append(a.baselines, base)
		totalBaselineTokens += int64(base)

		resTok := partTokensOf(p, gateway.PartResults)
		a.resultsTokSum += int64(resTok)

		cr := routeCacheRead(r)
		if cr >= 0 && p.Tokens > 0 {
			a.cacheHitSum += int64(cr)
			a.cacheTokSum += int64(p.Tokens)
			totalCacheRead += int64(cr)
			totalCacheDenom += int64(p.Tokens)
		}

		if sa != nil {
			if p.Tokens > sa.peak {
				sa.peak = p.Tokens
			}
			if win > sa.window {
				sa.window = win
			}
			if p.Turns > sa.turns {
				sa.turns = p.Turns
			}
			sa.resultsTok += int64(resTok)
			sa.promptTok += int64(p.Tokens)
			if !alreadyCounted && sa.prevPrompt > 0 && isCompacted(sa.prevPrompt, p.Tokens) {
				sa.compacts++
				a.compacts++
			}
			sa.prevPrompt = p.Tokens
		}

		// Accumulate parts and item-level telemetry (tools, skills, instructions, results).
		for _, pt := range p.Parts {
			partSums[pt.Kind] += int64(pt.Tokens)
			switch pt.Kind {
			case gateway.PartTools:
				for _, it := range pt.Items {
					name := strings.TrimSpace(it.Name)
					if name == "" {
						continue
					}
					ta := getTool(ag, name)
					ta.exposures++
					ta.defTokSum += int64(it.Tokens)
					if it.Tag == "mcp" || strings.HasPrefix(strings.ToLower(name), "mcp") {
						ta.isMCP = true
						ta.server = inferMCPServer(name)
					}
					if it.N > ta.toolCount {
						ta.toolCount = it.N
					}
					if ta.toolCount == 0 {
						ta.toolCount = 1
					}
					if it.Tokens >= 1500 {
						a.heavyTools[name] = max(a.heavyTools[name], it.Tokens)
					}
				}
			case gateway.PartResults:
				for _, it := range pt.Items {
					name := strings.TrimSpace(it.Name)
					if name == "" {
						continue
					}
					n := it.N
					if n <= 0 {
						n = 1
					}
					ta := getTool(ag, name)
					ta.resultCalls += n
					ta.resultTokens += it.Tokens
					a.toolCalls[name] += n
					if failed {
						a.toolErrs[name]++
					}
				}
			case gateway.PartSkills:
				for _, it := range pt.Items {
					nm := strings.TrimSpace(it.Name)
					if nm != "" {
						skillPromptAppear[nm]++
						if it.Tag == "loaded" || it.Tokens >= 300 {
							skillHits[nm]++
						}
					}
				}
			case gateway.PartMemory:
				for _, it := range pt.Items {
					nm := strings.TrimSpace(it.Name)
					if nm != "" {
						instrPromptAppear[nm]++
					}
				}
			}
		}
	}

	// 4. Build summary & 7-part breakdown.
	report.Summary.Sessions = len(sessMap)
	if totalCacheDenom > 0 {
		report.Summary.CacheHitRate = round4(float64(totalCacheRead) / float64(totalCacheDenom))
	}
	if totalPromptTokens > 0 {
		report.Summary.BaselineShare = round4(float64(totalBaselineTokens) / float64(totalPromptTokens))
	}
	for _, kind := range reviewPartOrder {
		sum := partSums[kind]
		avg := 0
		if totalPromptReqs > 0 {
			avg = int(sum / int64(totalPromptReqs))
		}
		share := 0.0
		if totalPromptTokens > 0 {
			share = round4(float64(sum) / float64(totalPromptTokens))
		}
		report.Parts = append(report.Parts, PartSummary{
			Kind:      kind,
			AvgTokens: avg,
			Share:     share,
		})
	}

	// 5. Build per-agent ContextSignals.
	agentNames := make([]string, 0, len(agents))
	for k := range agents {
		agentNames = append(agentNames, k)
	}
	sort.Strings(agentNames)

	for _, name := range agentNames {
		a := agents[name]
		report.Summary.Compacts += a.compacts
		win := defaultCtxWindow
		if len(a.windows) > 0 {
			win = intPercentile(a.windows, 0.5)
		}
		p90 := intPercentile(a.prompts, 0.9)
		baseMed := intPercentile(a.baselines, 0.5)
		baseShare := 0.0
		if win > 0 && baseMed > 0 {
			baseShare = round4(float64(baseMed) / float64(win))
		}
		cacheRate := 0.0
		if a.cacheTokSum > 0 {
			cacheRate = round4(float64(a.cacheHitSum) / float64(a.cacheTokSum))
		}
		errRate := 0.0
		if a.calls > 0 {
			errRate = round4(float64(a.errors) / float64(a.calls))
		}
		resShare := 0.0
		if a.promptTokSum > 0 {
			resShare = round4(float64(a.resultsTokSum) / float64(a.promptTokSum))
		}
		compactPerSess := 0.0
		if len(a.sessions) > 0 {
			compactPerSess = round4(float64(a.compacts) / float64(len(a.sessions)))
		}

		// Weighted health score out of 100 matching context.go's dimensions.
		cachePts := 35.0 * clamp01(cacheRate/0.90)
		leanPts := 25.0 * clamp01((0.30-baseShare)/0.25)
		resPts := 20.0 * clamp01((0.45-resShare)/0.35)
		relPts := 20.0 * clamp01((0.20-errRate)/0.20)
		score := int(math.Round(cachePts + leanPts + resPts + relPts))

		var heavy []string
		for tn := range a.heavyTools {
			heavy = append(heavy, tn)
		}
		sort.Slice(heavy, func(i, j int) bool {
			if a.heavyTools[heavy[i]] != a.heavyTools[heavy[j]] {
				return a.heavyTools[heavy[i]] > a.heavyTools[heavy[j]]
			}
			return heavy[i] < heavy[j]
		})
		if len(heavy) > 6 {
			heavy = heavy[:6]
		}

		var toolErrRates map[string]float64
		for tn, ec := range a.toolErrs {
			tc := a.toolCalls[tn]
			if ec > 0 && tc > 0 {
				if toolErrRates == nil {
					toolErrRates = map[string]float64{}
				}
				toolErrRates[tn] = round4(float64(ec) / float64(tc))
			}
		}

		report.Signals = append(report.Signals, ContextSignal{
			Agent:          name,
			Requests:       a.reqs,
			Sessions:       len(a.sessions),
			Score:          score,
			Window:         win,
			WindowPeakP90:  p90,
			BaselineTokens: baseMed,
			BaselineShare:  baseShare,
			CacheHitRate:   cacheRate,
			CompactPerSess: compactPerSess,
			ErrorRate:      errRate,
			ResultsShare:   resShare,
			ToolErrorRates: toolErrRates,
			HeavyTools:     heavy,
		})
	}

	// 6. Cluster anomalous and distill-pending sessions.
	for _, s := range sessMap {
		if s.isSubagent {
			continue
		}
		win := s.window
		if win <= 0 {
			win = defaultCtxWindow
		}
		peakFill := 0.0
		if win > 0 && s.peak > 0 {
			peakFill = round4(float64(s.peak) / float64(win))
		}
		resShare := 0.0
		if s.promptTok > 0 {
			resShare = round4(float64(s.resultsTok) / float64(s.promptTok))
		}

		ref := s.agent + ":" + s.id
		memCount := in.DistilledCount[ref]
		distillStatus := "skipped"
		if memCount > 0 {
			distillStatus = "done"
		} else if !s.last.IsZero() && now.Sub(s.last) < distillQuietAge {
			distillStatus = "active"
		} else if s.turns >= 2 || s.requests >= 4 {
			distillStatus = "pending"
			report.Summary.PendingDistill++
		}

		var reasons []string
		sev := 0
		if peakFill >= 0.75 || s.peak >= 150_000 {
			reasons = append(reasons, "giant")
			sev += 3
		}
		if s.compacts >= 3 {
			reasons = append(reasons, "compact_loop")
			sev += 4
		}
		if s.errors >= 3 || (s.requests >= 5 && float64(s.errors)/float64(s.requests) >= 0.20) {
			reasons = append(reasons, "error_loop")
			sev += 4
		}
		if resShare >= 0.35 && s.promptTok >= 20_000 {
			reasons = append(reasons, "results_bloat")
			sev += 2
		}
		if distillStatus == "pending" {
			reasons = append(reasons, "distill_pending")
			sev += 1
		}

		if len(reasons) == 0 && memCount == 0 {
			continue
		}
		title := strings.TrimSpace(s.title)
		if title == "" {
			title = s.id
		}
		report.Anomalies = append(report.Anomalies, SessionAnomaly{
			Agent:         s.agent,
			SessionID:     s.id,
			Title:         title,
			Cwd:           s.cwd,
			Model:         s.model,
			Requests:      s.requests,
			Turns:         s.turns,
			PeakTokens:    s.peak,
			Window:        win,
			PeakFill:      peakFill,
			Compacts:      s.compacts,
			Errors:        s.errors,
			ResultsShare:  resShare,
			Last:          s.last,
			Reasons:       reasons,
			DistillStatus: distillStatus,
			MemoriesCount: memCount,
			Severity:      sev,
		})
	}
	sort.Slice(report.Anomalies, func(i, j int) bool {
		if report.Anomalies[i].Severity != report.Anomalies[j].Severity {
			return report.Anomalies[i].Severity > report.Anomalies[j].Severity
		}
		return report.Anomalies[i].Last.After(report.Anomalies[j].Last)
	})
	if len(report.Anomalies) > maxAnomalies {
		report.Anomalies = report.Anomalies[:maxAnomalies]
	}
	for _, an := range report.Anomalies {
		if slices.ContainsFunc(an.Reasons, func(r string) bool { return r != "distill_pending" }) {
			report.Summary.AnomalyCount++
		}
	}

	// 7. Build cross-asset stats: Instructions, Skills, Harness Tools.
	report.Assets.Instructions = buildInstructionStats(in.Instructions, instrPromptAppear)
	report.Assets.Skills = buildSkillStats(in.Library, skillHits, skillPromptAppear)
	report.Assets.Tools = buildToolStats(toolMap)

	return report
}

func buildInstructionStats(iv *library.InstructionsView, appearances map[string]int) []AssetStat {
	if iv == nil {
		return []AssetStat{}
	}
	var activeAgents []string
	for _, a := range iv.Agents {
		if a.On {
			activeAgents = append(activeAgents, a.Agent)
		}
	}
	out := make([]AssetStat, 0, len(iv.Sets)+len(iv.Agents))
	for _, s := range iv.Sets {
		tok := EstimateTokens(s.Text)
		var flags []string
		if strings.TrimSpace(s.Text) == "" {
			flags = append(flags, "empty")
		} else if tok >= 3000 {
			flags = append(flags, "oversized")
		}
		var agents []string
		if s.Active {
			agents = slices.Clone(activeAgents)
		}
		src := "library:set"
		if s.File != "" {
			src = s.File
		}
		out = append(out, AssetStat{
			Kind:         "instruction",
			Name:         s.Name,
			Source:       src,
			Agents:       agents,
			EstTokens:    tok,
			PromptAppear: appearances[s.Name],
			Flags:        flags,
		})
	}
	for _, a := range iv.Agents {
		if strings.TrimSpace(a.Extra) == "" && a.Own == 0 && !a.Edited {
			continue
		}
		tok := EstimateTokens(a.Extra)
		var flags []string
		if tok >= 3000 {
			flags = append(flags, "oversized")
		}
		if a.Edited || (a.Own > 0 && !a.On) {
			flags = append(flags, "drift")
		}
		out = append(out, AssetStat{
			Kind:         "instruction",
			Name:         a.Name + " (agent)",
			Source:       a.Path,
			Agents:       []string{a.Agent},
			EstTokens:    tok,
			PromptAppear: appearances[a.Path],
			Flags:        flags,
		})
	}
	sort.Slice(out, func(i, j int) bool {
		if out[i].EstTokens != out[j].EstTokens {
			return out[i].EstTokens > out[j].EstTokens
		}
		return out[i].Name < out[j].Name
	})
	return out
}

func buildSkillStats(lib *library.View, hits, appearances map[string]int) []AssetStat {
	if lib == nil {
		return []AssetStat{}
	}
	goneSet := map[string]bool{}
	for _, ag := range lib.Agents {
		if ag.Gone {
			goneSet[ag.ID] = true
		}
	}
	out := make([]AssetStat, 0, len(lib.Skills))
	for _, sk := range lib.Skills {
		descTok := EstimateTokens(sk.Name + " " + sk.Description)
		h := hits[sk.Name]
		app := appearances[sk.Name]
		var flags []string
		var goneAgents []string
		for _, id := range sk.Agents {
			if goneSet[id] {
				goneAgents = append(goneAgents, id)
			}
		}
		if sk.Missing {
			flags = append(flags, "missing")
		}
		if sk.Gone != "" {
			flags = append(flags, "gone")
		}
		if len(sk.Description) >= 260 {
			flags = append(flags, "oversized")
		}
		if len(sk.Agents) > 0 && h == 0 && !sk.OffHere {
			flags = append(flags, "unused")
		}
		out = append(out, AssetStat{
			Kind:         "skill",
			Name:         sk.Name,
			Source:       sk.Source,
			Agents:       slices.Clone(sk.Agents),
			EstTokens:    descTok,
			DescChars:    len([]rune(sk.Description)),
			Hits:         h,
			PromptAppear: app,
			Flags:        flags,
			GoneAgents:   goneAgents,
		})
	}
	sort.Slice(out, func(i, j int) bool {
		if out[i].EstTokens != out[j].EstTokens {
			return out[i].EstTokens > out[j].EstTokens
		}
		return out[i].Name < out[j].Name
	})
	return out
}

type toolAcc struct {
	agent        string
	name         string
	server       string
	isMCP        bool
	toolCount    int
	exposures    int
	defTokSum    int64
	resultCalls  int
	resultTokens int
}

func buildToolStats(toolMap map[string]*toolAcc) []ToolStat {
	if len(toolMap) == 0 {
		return []ToolStat{}
	}
	agentDefSum := map[string]int64{}
	for _, ta := range toolMap {
		if ta.exposures > 0 {
			agentDefSum[ta.agent] += ta.defTokSum / int64(ta.exposures)
		}
	}
	out := make([]ToolStat, 0, len(toolMap))
	for _, ta := range toolMap {
		avgDef := 0
		if ta.exposures > 0 {
			avgDef = int(ta.defTokSum / int64(ta.exposures))
		}
		resAvg := 0
		if ta.resultCalls > 0 {
			resAvg = ta.resultTokens / ta.resultCalls
		}
		idle := ta.exposures >= 3 && ta.resultCalls == 0 && avgDef >= 150
		heavy := ta.resultTokens >= 15_000 || resAvg >= 4_000
		var waste int64
		if idle {
			waste = ta.defTokSum
		}
		share := 0.0
		if d := agentDefSum[ta.agent]; d > 0 && avgDef > 0 {
			share = round4(float64(avgDef) / float64(d))
		}
		out = append(out, ToolStat{
			Agent:         ta.agent,
			Name:          ta.name,
			Server:        ta.server,
			IsMCP:         ta.isMCP,
			ToolCount:     max(1, ta.toolCount),
			Exposures:     ta.exposures,
			AvgDefTokens:  avgDef,
			ResultCalls:   ta.resultCalls,
			ResultTokens:  ta.resultTokens,
			IdleExposure:  idle,
			HeavyResults:  heavy,
			ResultsAvgTok: resAvg,
			TotalDefWaste: waste,
			ShareOfTools:  share,
		})
	}
	sort.Slice(out, func(i, j int) bool {
		if out[i].TotalDefWaste != out[j].TotalDefWaste {
			return out[i].TotalDefWaste > out[j].TotalDefWaste
		}
		if out[i].AvgDefTokens != out[j].AvgDefTokens {
			return out[i].AvgDefTokens > out[j].AvgDefTokens
		}
		if out[i].ResultTokens != out[j].ResultTokens {
			return out[i].ResultTokens > out[j].ResultTokens
		}
		return out[i].Name < out[j].Name
	})
	return out
}

func inferMCPServer(name string) string {
	n := strings.TrimSpace(name)
	if after, ok := strings.CutPrefix(n, "mcp__"); ok {
		if srv, _, found := strings.Cut(after, "__"); found {
			return srv
		}
		return after
	}
	if after, ok := strings.CutPrefix(n, "mcp:"); ok {
		return strings.TrimSpace(after)
	}
	if srv, _, found := strings.Cut(n, "__"); found && srv != "" {
		return srv
	}
	return n
}

func clamp01(x float64) float64 {
	if x < 0 {
		return 0
	}
	if x > 1 {
		return 1
	}
	return x
}

func round4(x float64) float64 {
	return math.Round(x*10000) / 10000
}

// RenderReviewMarkdown renders a clean periodic review summary in Markdown.
func RenderReviewMarkdown(r ReviewReport) string {
	var b strings.Builder
	fmt.Fprintf(&b, "# 上下文周期复盘（近 %d 天）\n\n", r.Days)
	fmt.Fprintf(&b, "- 生成时间：%s\n", r.GeneratedAt.Format(time.RFC3339))
	if r.Agent != "" {
		fmt.Fprintf(&b, "- 筛选 Agent：%s\n", r.Agent)
	}
	fmt.Fprintf(&b, "- 会话总数：%d ｜ 网关请求：%d ｜ 缓存命中率：%.1f%% ｜ 首轮固定占比：%.1f%%\n",
		r.Summary.Sessions, r.Summary.GatewayRequests, r.Summary.CacheHitRate*100, r.Summary.BaselineShare*100)
	fmt.Fprintf(&b, "- 总压缩次数：%d ｜ 失败请求：%d ｜ 异常会话：%d ｜ 待提炼会话：%d\n\n",
		r.Summary.Compacts, r.Summary.Errors, r.Summary.AnomalyCount, r.Summary.PendingDistill)

	if len(r.Parts) > 0 {
		b.WriteString("## 一、上下文窗口构成\n\n| 分段 | 平均 Token | 占比 |\n| --- | ---: | ---: |\n")
		for _, p := range r.Parts {
			fmt.Fprintf(&b, "| %s | %d | %.1f%% |\n", p.Kind, p.AvgTokens, p.Share*100)
		}
		b.WriteString("\n")
	}

	if len(r.Signals) > 0 {
		b.WriteString("## 二、各 Agent 健康信号\n\n| Agent | 评分 | 会话 | P90 窗口 | 首轮基线 | 缓存命中 | 压缩/会话 | 错误率 |\n| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |\n")
		for _, s := range r.Signals {
			fmt.Fprintf(&b, "| %s | %d | %d | %d | %d (%.1f%%) | %.1f%% | %.2f | %.1f%% |\n",
				s.Agent, s.Score, s.Sessions, s.WindowPeakP90, s.BaselineTokens, s.BaselineShare*100, s.CacheHitRate*100, s.CompactPerSess, s.ErrorRate*100)
		}
		b.WriteString("\n")
	}

	if len(r.Anomalies) > 0 {
		b.WriteString("## 三、异常与待提炼会话（前 20 条）\n\n| Agent | 会话 | 峰值 / 窗口 | 压缩 | 报错 | 标签 | 提炼状态 |\n| --- | --- | ---: | ---: | ---: | --- | --- |\n")
		limit := min(20, len(r.Anomalies))
		for _, a := range r.Anomalies[:limit] {
			fmt.Fprintf(&b, "| %s | %s | %d / %d (%.0f%%) | %d | %d | %s | %s |\n",
				a.Agent, strings.ReplaceAll(a.Title, "|", "\\|"), a.PeakTokens, a.Window, a.PeakFill*100, a.Compacts, a.Errors, strings.Join(a.Reasons, ", "), a.DistillStatus)
		}
		b.WriteString("\n")
	}

	if len(r.Assets.Tools) > 0 {
		b.WriteString("## 四、Harness Tools 占用与调用（前 15 条）\n\n| Agent | 工具/Server | 定义均值 | 暴露次数 | 结果次数 | 结果 Token | 标记 |\n| --- | --- | ---: | ---: | ---: | ---: | --- |\n")
		limit := min(15, len(r.Assets.Tools))
		for _, t := range r.Assets.Tools[:limit] {
			var flags []string
			if t.IdleExposure {
				flags = append(flags, "零调用")
			}
			if t.HeavyResults {
				flags = append(flags, "大回显")
			}
			fmt.Fprintf(&b, "| %s | %s | %d | %d | %d | %d | %s |\n",
				t.Agent, t.Name, t.AvgDefTokens, t.Exposures, t.ResultCalls, t.ResultTokens, strings.Join(flags, ", "))
		}
		b.WriteString("\n")
	}

	return b.String()
}
