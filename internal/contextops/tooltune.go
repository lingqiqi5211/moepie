package contextops

import (
	"errors"
	"fmt"
	"slices"
	"sort"
	"strings"
	"sync"

	"github.com/yetone/magpie/internal/library"
)

var undoTuneMu sync.Mutex

// ToolRecommendation is a single opt-in adjustment for a harness's tools,
// MCP routing, or output compression plugins. Never applied automatically.
type ToolRecommendation struct {
	ID                      string   `json:"id"`
	Category                string   `json:"category"`     // disable_mcp_tools | enable_mcp_hub | enable_compressor | prune_redundant
	SupportLevel            string   `json:"supportLevel"` // auto | advisory
	Title                   string   `json:"title"`
	Evidence                string   `json:"evidence"`
	Harness                 string   `json:"harness"`
	HarnessLabel            string   `json:"harnessLabel,omitempty"`
	AgentID                 string   `json:"agentId,omitempty"`
	Server                  string   `json:"server,omitempty"`
	Tools                   []string `json:"tools,omitempty"`
	Compressor              string   `json:"compressor,omitempty"` // context-mode | rtk | fast-tools
	EstimatedSaveTokens     int      `json:"estimatedSaveTokens"`
	EstimatedResultsDropPct int      `json:"estimatedResultsDropPct,omitempty"`
	CanUndo                 bool     `json:"canUndo"`
	Applied                 bool     `json:"applied,omitempty"`
}

// ToolTuneInput collects the read-only observations required to build
// evidence-backed harness tool recommendations.
type ToolTuneInput struct {
	Report  ReviewReport
	Library *library.View
	CtxMode *library.CtxModeView
	RTK     *library.RTKView
}

// ToolApplier executes reversible library mutations for opt-in tool adjustments.
// Tests supply an in-memory fake so real agent configs are untouched.
type ToolApplier interface {
	GetServerDisabledTools(server string) ([]string, bool)
	SetServerDisabledTools(server string, off []string) error
	GetMCPHub() bool
	SetMCPHub(on bool) error
	GetCtxMode(agentID string) bool
	SetCtxMode(agentID string, on bool) error
	GetRTK(agentID string) bool
	SetRTK(agentID string, on bool) error
	GetSkillAgents(skill string) ([]string, bool)
	SetSkillAgents(skill string, agents []string) error
}

// LibraryToolApplier bridges ToolApplier to internal/library.
type LibraryToolApplier struct{}

func (LibraryToolApplier) GetServerDisabledTools(server string) ([]string, bool) {
	v, err := library.Glance(nil)
	if err != nil || v == nil {
		return nil, false
	}
	for _, s := range v.Servers {
		if s.Server != nil && s.Name == server {
			return slices.Clone(s.DisabledTools), true
		}
	}
	return nil, false
}

func (LibraryToolApplier) SetServerDisabledTools(server string, off []string) error {
	_, err := library.ServerTools(server, off)
	return err
}

func (LibraryToolApplier) GetMCPHub() bool {
	v, err := library.Glance(nil)
	return err == nil && v != nil && v.MCPHub
}

func (LibraryToolApplier) SetMCPHub(on bool) error {
	_, err := library.SetMCPHub(on)
	return err
}

func (LibraryToolApplier) GetCtxMode(agentID string) bool {
	v := library.ReadCtxMode()
	if v == nil {
		return false
	}
	for _, a := range v.Agents {
		if a.ID == agentID {
			return a.On
		}
	}
	return false
}

func (LibraryToolApplier) SetCtxMode(agentID string, on bool) error {
	_, err := library.SetCtxMode(agentID, on)
	return err
}

func (LibraryToolApplier) GetRTK(agentID string) bool {
	v := library.ReadRTK()
	if v == nil {
		return false
	}
	for _, a := range v.Agents {
		if a.ID == agentID {
			return a.On
		}
	}
	return false
}

func (LibraryToolApplier) SetRTK(agentID string, on bool) error {
	_, err := library.SetRTK(agentID, on)
	return err
}

func (LibraryToolApplier) GetSkillAgents(skill string) ([]string, bool) {
	v, err := library.Glance(nil)
	if err != nil || v == nil {
		return nil, false
	}
	for _, sk := range v.Skills {
		if sk.Name == skill {
			return slices.Clone(sk.Agents), true
		}
	}
	return nil, false
}

func (LibraryToolApplier) SetSkillAgents(skill string, agents []string) error {
	_, err := library.SkillAgents(skill, agents)
	return err
}

// BuildToolRecommendations computes strictly opt-in recommendations tailored
// to each harness's native capabilities.
func BuildToolRecommendations(in ToolTuneInput) []ToolRecommendation {
	var out []ToolRecommendation
	lib := in.Library

	// Map agents by ID for ToolsOff and Gone checks.
	agentByID := map[string]library.AgentView{}
	if lib != nil {
		for _, a := range lib.Agents {
			agentByID[a.ID] = a
		}
	}

	// 1. Per-tool disabling for idle MCP tools on harnesses supporting ToolsOff.
	if lib != nil {
		// Group all MCP tool stats by inferred MCP server name so cross-agent usage is
		// checked before recommending any server-wide tool disablement.
		statsByServer := map[string][]ToolStat{}
		for _, ts := range in.Report.Assets.Tools {
			if !ts.IsMCP {
				continue
			}
			srv := ts.Server
			if srv == "" {
				srv = inferMCPServer(ts.Name)
			}
			statsByServer[srv] = append(statsByServer[srv], ts)
		}

		for _, srv := range lib.Servers {
			if srv.Server == nil || len(srv.Agents) == 0 {
				continue
			}
			allStats := statsByServer[srv.Name]
			if len(allStats) == 0 {
				continue
			}
			var nativeAgents []string
			for _, aid := range srv.Agents {
				if av, ok := agentByID[aid]; ok && av.ToolsOff && !av.Gone {
					nativeAgents = append(nativeAgents, av.Name)
				}
			}
			if len(nativeAgents) == 0 {
				continue
			}

			// Aggregate calls across ALL agents attached to srv before flagging a tool idle.
			usedByTool := map[string]int{}
			serverLevelCalls := false
			var idleStats []ToolStat
			for _, st := range allStats {
				attached := false
				for _, aid := range srv.Agents {
					if sameAgentFamily(aid, st.Agent) {
						attached = true
						break
					}
				}
				if !attached {
					continue
				}
				toolName := stripMCPServerPrefix(st.Name, srv.Name)
				if toolName == "" || toolName == srv.Name {
					if st.ResultCalls > 0 {
						serverLevelCalls = true
					}
					continue
				}
				if st.ResultCalls > 0 {
					usedByTool[toolName] += st.ResultCalls
				}
				if st.IdleExposure && st.Exposures >= 3 {
					idleStats = append(idleStats, st)
				}
			}
			if serverLevelCalls || len(idleStats) == 0 {
				continue
			}

			var candidateTools []string
			saveTokens := 0
			exposures := 0
			for _, st := range idleStats {
				toolName := stripMCPServerPrefix(st.Name, srv.Name)
				if toolName == "" || toolName == srv.Name || slices.Contains(srv.DisabledTools, toolName) {
					continue
				}
				if usedByTool[toolName] > 0 {
					continue
				}
				if !slices.Contains(candidateTools, toolName) {
					candidateTools = append(candidateTools, toolName)
					saveTokens += st.AvgDefTokens
				}
				exposures += st.Exposures
			}
			if len(candidateTools) == 0 {
				continue
			}
			sort.Strings(candidateTools)
			out = append(out, ToolRecommendation{
				ID:                  "tooltune:disable:" + srv.Name,
				Category:            "disable_mcp_tools",
				SupportLevel:        "auto",
				Title:               fmt.Sprintf("Disable %d unused tool(s) from MCP server \"%s\"", len(candidateTools), srv.Name),
				Evidence:            fmt.Sprintf("Exposed %d times in the last %d days with 0 recorded calls; applies natively to %s.", exposures, in.Report.Days, strings.Join(nativeAgents, ", ")),
				Harness:             "native",
				HarnessLabel:        strings.Join(nativeAgents, ", "),
				Server:              srv.Name,
				Tools:               candidateTools,
				EstimatedSaveTokens: max(saveTokens, len(candidateTools)*250),
				CanUndo:             true,
			})
		}

		// 2. Recommend MCP Router (deferred tool search) when eager tool definitions are heavy.
		if !lib.MCPHub {
			activeServers := 0
			hasMagpieServer := false
			for _, srv := range lib.Servers {
				if srv.Server != nil && strings.EqualFold(srv.Name, "magpie") {
					hasMagpieServer = true
				}
				if len(srv.Agents) > 0 {
					activeServers++
				}
			}
			hasHTTPAgent := false
			for _, av := range lib.Agents {
				if !av.Gone && !av.NoRemote {
					hasHTTPAgent = true
					break
				}
			}
			mcpToolsByAgent := map[string]int{}
			mcpTokensByAgent := map[string]int{}
			for _, ts := range in.Report.Assets.Tools {
				if ts.IsMCP {
					mcpToolsByAgent[ts.Agent] += max(1, ts.ToolCount)
					mcpTokensByAgent[ts.Agent] += ts.AvgDefTokens
				}
			}
			totalMCPTools := 0
			for _, n := range mcpToolsByAgent {
				if n > totalMCPTools {
					totalMCPTools = n
				}
			}
			totalMCPTokens := 0
			for _, tok := range mcpTokensByAgent {
				if tok > totalMCPTokens {
					totalMCPTokens = tok
				}
			}
			if !hasMagpieServer && hasHTTPAgent && ((activeServers >= 2 && totalMCPTools >= 15) || totalMCPTokens >= 6000) {
				save := totalMCPTokens * 6 / 10
				if save < 2000 {
					save = totalMCPTools * 180
				}
				out = append(out, ToolRecommendation{
					ID:                  "tooltune:mcp-hub",
					Category:            "enable_mcp_hub",
					SupportLevel:        "auto",
					Title:               "Enable MCP Router for on-demand tool discovery",
					Evidence:            fmt.Sprintf("%d active MCP servers expose ~%d tools (~%d tokens/turn); routing defers full schemas until needed.", activeServers, totalMCPTools, totalMCPTokens),
					Harness:             "router",
					HarnessLabel:        "All HTTP-capable harnesses",
					EstimatedSaveTokens: save,
					CanUndo:             true,
				})
			}
		}

		// 4. Redundant / broken / gone-agent MCP server assignments.
		for _, srv := range lib.Servers {
			if srv.Server == nil {
				continue
			}
			var goneIDs []string
			for _, aid := range srv.Agents {
				if av, ok := agentByID[aid]; ok && av.Gone {
					goneIDs = append(goneIDs, aid)
				}
			}
			if len(srv.Problems) > 0 || len(goneIDs) > 0 {
				reasons := []string{}
				if len(srv.Problems) > 0 {
					reasons = append(reasons, fmt.Sprintf("%d agent wiring problem(s)", len(srv.Problems)))
				}
				if len(goneIDs) > 0 {
					reasons = append(reasons, fmt.Sprintf("attached to uninstalled agent(s): %s", strings.Join(goneIDs, ", ")))
				}
				out = append(out, ToolRecommendation{
					ID:                  "tooltune:redundant:" + srv.Name,
					Category:            "prune_redundant",
					SupportLevel:        "advisory",
					Title:               fmt.Sprintf("Review failing or stale MCP server \"%s\"", srv.Name),
					Evidence:            strings.Join(reasons, "; "),
					Harness:             "native",
					Server:              srv.Name,
					EstimatedSaveTokens: 600,
					CanUndo:             false,
				})
			}
		}
	}

	// 3. Output compression recommendations (context-mode / RTK / fast-tools) when PartResults bloats context.
	bloatAgents := map[string]float64{}
	for _, sig := range in.Report.Signals {
		if sig.ResultsShare >= 0.30 {
			bloatAgents[sig.Agent] = sig.ResultsShare
		}
	}
	for _, an := range in.Report.Anomalies {
		if slices.Contains(an.Reasons, "results_bloat") {
			if an.ResultsShare > bloatAgents[an.Agent] {
				bloatAgents[an.Agent] = an.ResultsShare
			}
		}
	}

	bloatKeys := make([]string, 0, len(bloatAgents))
	for aid := range bloatAgents {
		bloatKeys = append(bloatKeys, aid)
	}
	sort.Strings(bloatKeys)

	type compCandidate struct {
		share float64
		rec   ToolRecommendation
	}
	bestComp := map[string]compCandidate{}
	putComp := func(key string, share float64, rec ToolRecommendation) {
		if cur, ok := bestComp[key]; !ok || share > cur.share {
			bestComp[key] = compCandidate{share: share, rec: rec}
		}
	}

	for _, aid := range bloatKeys {
		share := bloatAgents[aid]
		// Check context-mode support first.
		recommended := false
		if in.CtxMode != nil && in.CtxMode.NodeOK {
			for _, ag := range in.CtxMode.Agents {
				if sameAgentFamily(ag.ID, aid) && ag.Err == "" && !ag.On {
					putComp("ctxmode:"+ag.ID, share, ToolRecommendation{
						ID:                      "tooltune:ctxmode:" + ag.ID,
						Category:                "enable_compressor",
						SupportLevel:            "auto",
						Title:                   fmt.Sprintf("Enable context-mode for %s to curb large tool outputs", ag.Name),
						Evidence:                fmt.Sprintf("Tool results reached %.0f%% of prompt volume in the last %d days.", share*100, in.Report.Days),
						Harness:                 "router",
						HarnessLabel:            ag.Name,
						AgentID:                 ag.ID,
						Compressor:              "context-mode",
						EstimatedResultsDropPct: 40,
						EstimatedSaveTokens:     3500,
						CanUndo:                 true,
					})
					recommended = true
					break
				}
			}
		}
		if !recommended && in.RTK != nil {
			for _, ag := range in.RTK.Agents {
				if sameAgentFamily(ag.ID, aid) && !ag.On && ag.Blocked == "" && !ag.NoHook && !ag.Asleep && rtkAvailableFor(in.RTK, ag) {
					putComp("rtk:"+ag.ID, share, ToolRecommendation{
						ID:                      "tooltune:rtk:" + ag.ID,
						Category:                "enable_compressor",
						SupportLevel:            "auto",
						Title:                   fmt.Sprintf("Enable RTK shell output condensation for %s", ag.Name),
						Evidence:                fmt.Sprintf("Tool results reached %.0f%% of prompt volume in the last %d days.", share*100, in.Report.Days),
						Harness:                 "router",
						HarnessLabel:            ag.Name,
						AgentID:                 ag.ID,
						Compressor:              "rtk",
						EstimatedResultsDropPct: 35,
						EstimatedSaveTokens:     2800,
						CanUndo:                 true,
					})
					recommended = true
					break
				}
			}
		}
		if !recommended && sameAgentFamily(aid, "agy") {
			putComp("fasttools:agy", share, ToolRecommendation{
				ID:                      "tooltune:fasttools:" + aid,
				Category:                "enable_compressor",
				SupportLevel:            "advisory",
				Title:                   "Enable fast-tools plugin for Antigravity",
				Evidence:                fmt.Sprintf("Tool results reached %.0f%% of prompt volume; batched search/slice reads reduce multi-turn bloat.", share*100),
				Harness:                 "router",
				HarnessLabel:            "Antigravity",
				AgentID:                 aid,
				Compressor:              "fast-tools",
				EstimatedResultsDropPct: 30,
				EstimatedSaveTokens:     2500,
				CanUndo:                 false,
			})
		}
	}
	for _, c := range bestComp {
		out = append(out, c.rec)
	}

	sort.Slice(out, func(i, j int) bool {
		if out[i].SupportLevel != out[j].SupportLevel {
			return out[i].SupportLevel == "auto"
		}
		if out[i].EstimatedSaveTokens != out[j].EstimatedSaveTokens {
			return out[i].EstimatedSaveTokens > out[j].EstimatedSaveTokens
		}
		return out[i].ID < out[j].ID
	})
	return out
}

// ApplyToolRecommendations executes only the user-selected auto recommendations
// and records an UndoRecord before returning.
func ApplyToolRecommendations(ids []string, recs []ToolRecommendation, applier ToolApplier) (UndoRecord, error) {
	if len(ids) == 0 {
		return UndoRecord{}, errors.New("no recommendations selected")
	}
	if applier == nil {
		applier = LibraryToolApplier{}
	}
	byID := map[string]ToolRecommendation{}
	for _, r := range recs {
		byID[r.ID] = r
	}

	var steps []UndoStep
	var titles []string
	failBatch := func(err error) (UndoRecord, error) {
		if len(steps) > 0 {
			rec, undoErr := RecordUndo(UndoRecord{
				Scope: "tune",
				Title: strings.Join(titles, "; ") + " (partial)",
				Steps: steps,
			})
			return rec, errors.Join(err, undoErr)
		}
		return UndoRecord{}, err
	}
	seenIDs := map[string]bool{}
	for _, id := range ids {
		if seenIDs[id] {
			continue
		}
		seenIDs[id] = true
		rec, ok := byID[id]
		if !ok {
			return failBatch(fmt.Errorf("recommendation %q is no longer active", id))
		}
		if rec.SupportLevel != "auto" {
			return failBatch(fmt.Errorf("recommendation %q is advisory only and must be reviewed manually", id))
		}
		switch rec.Category {
		case "disable_mcp_tools":
			prev, ok := applier.GetServerDisabledTools(rec.Server)
			if !ok {
				return failBatch(fmt.Errorf("MCP server %q not found in Library", rec.Server))
			}
			merged := slices.Clone(prev)
			for _, t := range rec.Tools {
				if !slices.Contains(merged, t) {
					merged = append(merged, t)
				}
			}
			sort.Strings(merged)
			if err := applier.SetServerDisabledTools(rec.Server, merged); err != nil {
				return failBatch(err)
			}
			steps = append(steps, UndoStep{
				Kind:     "mcp_tools_off",
				Target:   rec.Server,
				PrevList: prev,
				NewList:  merged,
				Summary:  rec.Title,
			})
			titles = append(titles, rec.Title)

		case "enable_mcp_hub":
			prev := applier.GetMCPHub()
			if err := applier.SetMCPHub(true); err != nil {
				return failBatch(err)
			}
			steps = append(steps, UndoStep{
				Kind:     "mcp_hub",
				Target:   "mcpHub",
				PrevBool: prev,
				NewBool:  true,
				Summary:  rec.Title,
			})
			titles = append(titles, rec.Title)

		case "enable_compressor":
			switch rec.Compressor {
			case "context-mode":
				agentID := strings.TrimSpace(rec.AgentID)
				if agentID == "" {
					agentID = strings.TrimPrefix(rec.ID, "tooltune:ctxmode:")
				}
				if agentID == "" {
					return failBatch(fmt.Errorf("recommendation %q is missing target agent ID", rec.ID))
				}
				prev := applier.GetCtxMode(agentID)
				if err := applier.SetCtxMode(agentID, true); err != nil {
					return failBatch(err)
				}
				steps = append(steps, UndoStep{
					Kind:     "ctxmode",
					Target:   agentID,
					PrevBool: prev,
					NewBool:  true,
					Summary:  rec.Title,
				})
				titles = append(titles, rec.Title)
			case "rtk":
				agentID := strings.TrimSpace(rec.AgentID)
				if agentID == "" {
					agentID = strings.TrimPrefix(rec.ID, "tooltune:rtk:")
				}
				if agentID == "" {
					return failBatch(fmt.Errorf("recommendation %q is missing target agent ID", rec.ID))
				}
				prev := applier.GetRTK(agentID)
				if err := applier.SetRTK(agentID, true); err != nil {
					return failBatch(err)
				}
				steps = append(steps, UndoStep{
					Kind:     "rtk",
					Target:   agentID,
					PrevBool: prev,
					NewBool:  true,
					Summary:  rec.Title,
				})
				titles = append(titles, rec.Title)
			default:
				return failBatch(fmt.Errorf("unsupported compressor %q", rec.Compressor))
			}
		default:
			return failBatch(fmt.Errorf("unsupported recommendation category %q", rec.Category))
		}
	}

	if len(steps) == 0 {
		return UndoRecord{}, errors.New("no changes were applied")
	}
	return RecordUndo(UndoRecord{
		Scope: "tune",
		Title: strings.Join(titles, "; "),
		Steps: steps,
	})
}

// UndoToolAdjustment reverts a recorded tool tuning transaction in reverse order.
func UndoToolAdjustment(undoID string, applier ToolApplier) (UndoRecord, error) {
	undoTuneMu.Lock()
	defer undoTuneMu.Unlock()

	if applier == nil {
		applier = LibraryToolApplier{}
	}
	rec, err := FindUndo(undoID, "tune")
	if err != nil {
		return UndoRecord{}, err
	}
	if rec.Undone {
		return rec, errors.New("that adjustment was already undone")
	}

	for i := len(rec.Steps) - 1; i >= 0; i-- {
		st := rec.Steps[i]
		if st.Undone {
			continue
		}
		switch st.Kind {
		case "mcp_tools_off":
			// Only remove the tools that THIS step added, preserving any
			// manual tool toggles the user made after applying.
			cur, ok := applier.GetServerDisabledTools(st.Target)
			if ok {
				added := map[string]bool{}
				for _, t := range st.NewList {
					if !slices.Contains(st.PrevList, t) {
						added[t] = true
					}
				}
				restored := make([]string, 0, len(cur))
				for _, t := range cur {
					if !added[t] {
						restored = append(restored, t)
					}
				}
				if err := applier.SetServerDisabledTools(st.Target, restored); err != nil {
					return rec, err
				}
			}
		case "mcp_hub":
			if err := applier.SetMCPHub(st.PrevBool); err != nil {
				return rec, err
			}
		case "ctxmode":
			if err := applier.SetCtxMode(st.Target, st.PrevBool); err != nil {
				return rec, err
			}
		case "rtk":
			if err := applier.SetRTK(st.Target, st.PrevBool); err != nil {
				return rec, err
			}
		}
		rec.Steps[i].Undone = true
		if err := UpdateUndo(rec); err != nil {
			return rec, err
		}
	}

	if err := MarkUndone(rec.ID); err != nil {
		return rec, err
	}
	rec.Undone = true
	return rec, nil
}

func rtkAvailableFor(view *library.RTKView, ag library.RTKAgent) bool {
	if view == nil {
		return false
	}
	if ag.WSL == "" {
		return view.Path != ""
	}
	for _, d := range view.WSL {
		if d.Name == ag.WSL {
			return d.Path != "" && !d.Asleep
		}
	}
	return false
}

func stripMCPServerPrefix(full, server string) string {
	s := strings.TrimSpace(full)
	if after, ok := strings.CutPrefix(s, "mcp__"+server+"__"); ok {
		return after
	}
	if after, ok := strings.CutPrefix(s, server+"__"); ok {
		return after
	}
	if after, ok := strings.CutPrefix(s, server+"_"); ok {
		return after
	}
	return s
}

func sameAgentFamily(a, b string) bool {
	base := func(x string) string {
		x = strings.ToLower(strings.TrimSpace(x))
		x, _, _ = strings.Cut(x, "#")
		x, _, _ = strings.Cut(x, "@")
		if x == "claude-code" || x == "claude-desktop" {
			return "claude"
		}
		if x == "antigravity" {
			return "agy"
		}
		return x
	}
	return base(a) == base(b)
}
