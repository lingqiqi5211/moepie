package contextops

import (
	"fmt"
	"slices"
	"sort"
	"strings"

	"github.com/yetone/magpie/internal/library"
)

// DietAdvice describes a concrete fixed-prompt bloat finding for an agent or asset.
type DietAdvice struct {
	ID                  string  `json:"id"`
	AssetKind           string  `json:"assetKind"` // instruction | skill | tools | baseline
	Agent               string  `json:"agent,omitempty"`
	Name                string  `json:"name"`
	CurrentTokens       int     `json:"currentTokens"`
	Share               float64 `json:"share,omitempty"`
	EstimatedSaveTokens int     `json:"estimatedSaveTokens"`
	Severity            string  `json:"severity"` // warn | info
	Title               string  `json:"title"`
	Reason              string  `json:"reason"`
	ActionHint          string  `json:"actionHint"`
}

// BuildPromptDiet inspects fixed prompt overhead across instructions, skills,
// and tools, returning prioritized reduction opportunities.
func BuildPromptDiet(report ReviewReport, lib *library.View) []DietAdvice {
	var out []DietAdvice

	// 1. Flag agents whose fixed baseline exceeds 20% of the context window.
	for _, sig := range report.Signals {
		if sig.BaselineShare >= 0.20 && sig.BaselineTokens >= 8000 {
			save := sig.BaselineTokens - int(float64(sig.Window)*0.12)
			if save < 2000 {
				save = sig.BaselineTokens / 4
			}
			sev := "info"
			if sig.BaselineShare >= 0.28 {
				sev = "warn"
			}
			out = append(out, DietAdvice{
				ID:                  "diet:baseline:" + sig.Agent,
				AssetKind:           "baseline",
				Agent:               sig.Agent,
				Name:                sig.Agent,
				CurrentTokens:       sig.BaselineTokens,
				Share:               sig.BaselineShare,
				EstimatedSaveTokens: save,
				Severity:            sev,
				Title:               fmt.Sprintf("%s fixed prompt baseline takes %.0f%% of the window", sig.Agent, sig.BaselineShare*100),
				Reason:              fmt.Sprintf("System, instructions, skills and tool definitions average %d tokens on every turn.", sig.BaselineTokens),
				ActionHint:          "Trim oversized instructions, idle skills, or enable deferred MCP tool loading.",
			})
		}
	}

	// 2. Oversized shared or per-agent instructions (>= 3000 estimated tokens).
	for _, ins := range report.Assets.Instructions {
		if len(ins.Agents) == 0 {
			continue
		}
		if ins.EstTokens >= 3000 {
			name := strings.TrimSpace(ins.Name)
			if name == "" {
				name = "Default"
			}
			out = append(out, DietAdvice{
				ID:                  "diet:instruction:" + name,
				AssetKind:           "instruction",
				Name:                name,
				CurrentTokens:       ins.EstTokens,
				EstimatedSaveTokens: ins.EstTokens / 3,
				Severity:            "warn",
				Title:               fmt.Sprintf("Instruction \"%s\" adds ~%d tokens to every conversation", name, ins.EstTokens),
				Reason:              "Long always-loaded instructions reduce cacheable room and dilute task focus.",
				ActionHint:          "Move infrequent workflows into on-demand skills or project-scoped files.",
			})
		}
	}

	// 3. Idle enabled skills or skills with bloated trigger descriptions.
	skillOffHere := map[string]bool{}
	if lib != nil {
		for _, lsk := range lib.Skills {
			if lsk.OffHere {
				skillOffHere[lsk.Name] = true
			}
		}
	}
	hasSkillHits := slices.ContainsFunc(report.Assets.Skills, func(sk AssetStat) bool {
		return sk.Hits > 0
	})
	var unusedSkills []AssetStat
	unusedTokens := 0
	for _, sk := range report.Assets.Skills {
		if len(sk.Agents) == 0 || skillOffHere[sk.Name] {
			continue
		}
		if sk.DescChars >= 260 {
			out = append(out, DietAdvice{
				ID:                  "diet:skill-desc:" + sk.Name,
				AssetKind:           "skill",
				Name:                sk.Name,
				CurrentTokens:       sk.EstTokens,
				EstimatedSaveTokens: max(30, sk.EstTokens/2),
				Severity:            "info",
				Title:               fmt.Sprintf("Skill \"%s\" has a long trigger description (%d chars)", sk.Name, sk.DescChars),
				Reason:              "Skill descriptions are injected into every session's skill catalog before the skill is ever invoked.",
				ActionHint:          "Tighten the frontmatter description to 1-2 crisp sentences.",
			})
		}
		if hasSkillHits {
			for _, f := range sk.Flags {
				if f == "unused" {
					unusedSkills = append(unusedSkills, sk)
					unusedTokens += sk.EstTokens
					break
				}
			}
		}
	}
	if len(unusedSkills) >= 3 && unusedTokens >= 150 {
		out = append(out, DietAdvice{
			ID:                  "diet:skills-unused",
			AssetKind:           "skill",
			Name:                fmt.Sprintf("%d unused skills", len(unusedSkills)),
			CurrentTokens:       unusedTokens,
			EstimatedSaveTokens: unusedTokens,
			Severity:            "info",
			Title:               fmt.Sprintf("%d enabled skills had zero invocations in the last %d days", len(unusedSkills), report.Days),
			Reason:              fmt.Sprintf("Their catalog entries still occupy ~%d tokens on every turn.", unusedTokens),
			ActionHint:          "Disable unused skills per agent in Library or Clean.",
		})
	}

	// 4. Heavy MCP tool definition footprint when MCP Router is off (measured per agent, max across agents).
	mcpDefByAgent := map[string]int{}
	for _, ts := range report.Assets.Tools {
		if ts.IsMCP {
			mcpDefByAgent[ts.Agent] += ts.AvgDefTokens
		}
	}
	mcpDefTotal := 0
	for _, tok := range mcpDefByAgent {
		if tok > mcpDefTotal {
			mcpDefTotal = tok
		}
	}
	if mcpDefTotal >= 6000 && (lib == nil || !lib.MCPHub) {
		out = append(out, DietAdvice{
			ID:                  "diet:mcp-defs",
			AssetKind:           "tools",
			Name:                "MCP tool definitions",
			CurrentTokens:       mcpDefTotal,
			EstimatedSaveTokens: mcpDefTotal * 6 / 10,
			Severity:            "warn",
			Title:               fmt.Sprintf("Eager MCP tool definitions occupy ~%d tokens per turn", mcpDefTotal),
			Reason:              "All tools from attached MCP servers are serialized upfront even when never called.",
			ActionHint:          "Use the optional Harness Tools adjustments below to turn off idle tools or enable MCP Router.",
		})
	}

	sort.Slice(out, func(i, j int) bool {
		if out[i].EstimatedSaveTokens != out[j].EstimatedSaveTokens {
			return out[i].EstimatedSaveTokens > out[j].EstimatedSaveTokens
		}
		return out[i].ID < out[j].ID
	})
	return out
}
