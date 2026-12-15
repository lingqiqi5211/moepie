package contextops

import (
	"fmt"
	"sort"
	"strconv"
	"strings"
	"time"
	"unicode"

	"gopkg.in/yaml.v3"
)

// MemoryBrief is a decoupled projection of a Memory used for cross-asset
// promotion suggestions (avoids circular imports between contextops and memgraph).
type MemoryBrief struct {
	ID         string    `json:"id"`
	Title      string    `json:"title"`
	Body       string    `json:"body"`
	Space      string    `json:"space"`
	Kind       string    `json:"kind"`
	Tags       []string  `json:"tags,omitempty"`
	Importance float64   `json:"importance"`
	Status     string    `json:"status"`
	Fixed      bool      `json:"fixed,omitempty"`
	Uses       int       `json:"uses"`
	Skill      string    `json:"skill,omitempty"`
	Updated    time.Time `json:"updated,omitempty"`
}

// PromotionSuggestion proposes elevating a mature memory across context layers:
//   - "to_global": same preference/rule learned in >=2 project spaces
//   - "to_instruction": durable high-importance global rule suitable for shared instructions
//   - "to_skill": frequently recalled procedure ready to become a SKILL.md
type PromotionSuggestion struct {
	ID          string   `json:"id"`
	Kind        string   `json:"kind"` // to_global | to_instruction | to_skill
	Title       string   `json:"title"`
	Reason      string   `json:"reason"`
	MemoryIDs   []string `json:"memoryIds"`
	Spaces      []string `json:"spaces,omitempty"`
	SuggestedAs string   `json:"suggestedAs,omitempty"` // proposed skill slug or instruction title
	Preview     string   `json:"preview"`
}

const skillPromoteMinUses = 5

// BuildPromotions analyzes active memories to suggest cross-asset elevations.
func BuildPromotions(ms []MemoryBrief, declined map[string]bool) []PromotionSuggestion {
	var out []PromotionSuggestion

	// 1. Procedure memories recalled >= 5 times without an existing skill -> to_skill.
	for _, m := range ms {
		if m.Status != "active" || m.Kind != "procedure" || m.Skill != "" || m.Uses < skillPromoteMinUses {
			continue
		}
		key := "to_skill:" + m.ID
		if declined[key] {
			continue
		}
		slug := skillSlug(m.Title, m.ID)
		out = append(out, PromotionSuggestion{
			ID:          key,
			Kind:        "to_skill",
			Title:       fmt.Sprintf("Turn procedure \"%s\" into a reusable Skill", m.Title),
			Reason:      fmt.Sprintf("Recalled %d times in searches; packaging as SKILL.md keeps it on-demand and shareable across agents.", m.Uses),
			MemoryIDs:   []string{m.ID},
			Spaces:      []string{m.Space},
			SuggestedAs: slug,
			Preview:     RenderSkillDraft(slug, m.Title, m.Body),
		})
	}

	// 2. Same or high-overlap rule/preference/fact across >= 2 non-global project spaces -> to_global.
	var projectMems []MemoryBrief
	for _, m := range ms {
		if m.Status == "active" && m.Space != "" && m.Space != "global" {
			projectMems = append(projectMems, m)
		}
	}
	wordSets := make([]map[string]struct{}, len(projectMems))
	for i, m := range projectMems {
		wordSets[i] = promoteWords(m.Title + " " + m.Body)
	}
	usedInCluster := map[string]bool{}
	for i := 0; i < len(projectMems); i++ {
		if usedInCluster[projectMems[i].ID] {
			continue
		}
		wsI := wordSets[i]
		if len(wsI) < 3 {
			continue
		}
		cluster := []MemoryBrief{projectMems[i]}
		spaces := map[string]bool{projectMems[i].Space: true}
		for j := i + 1; j < len(projectMems); j++ {
			if usedInCluster[projectMems[j].ID] || projectMems[j].Space == projectMems[i].Space {
				continue
			}
			if promoteJaccard(wsI, wordSets[j]) >= 0.55 {
				cluster = append(cluster, projectMems[j])
				spaces[projectMems[j].Space] = true
			}
		}
		if len(spaces) < 2 {
			continue
		}
		ids := make([]string, 0, len(cluster))
		spList := make([]string, 0, len(spaces))
		for _, cm := range cluster {
			usedInCluster[cm.ID] = true
			ids = append(ids, cm.ID)
		}
		for sp := range spaces {
			spList = append(spList, sp)
		}
		sort.Strings(ids)
		sort.Strings(spList)
		key := "to_global:" + strings.Join(ids, ",")
		if declined[key] {
			continue
		}
		out = append(out, PromotionSuggestion{
			ID:        key,
			Kind:      "to_global",
			Title:     fmt.Sprintf("Promote \"%s\" across %d spaces to global", cluster[0].Title, len(spList)),
			Reason:    fmt.Sprintf("The same pattern appeared independently in %s.", strings.Join(spList, ", ")),
			MemoryIDs: ids,
			Spaces:    spList,
			Preview:   cluster[0].Body,
		})
	}

	// 3. High-importance fixed global rules frequently recalled -> to_instruction.
	for _, m := range ms {
		if m.Status != "active" || m.Space != "global" || m.Kind != "rule" {
			continue
		}
		if m.Importance < 0.85 || m.Uses < 3 {
			continue
		}
		key := "to_instruction:" + m.ID
		if declined[key] {
			continue
		}
		out = append(out, PromotionSuggestion{
			ID:          key,
			Kind:        "to_instruction",
			Title:       fmt.Sprintf("Add high-weight rule \"%s\" to shared preset instructions", m.Title),
			Reason:      fmt.Sprintf("Global rule (importance %.2f, recalled %d times) is worth holding in shared instructions.", m.Importance, m.Uses),
			MemoryIDs:   []string{m.ID},
			Spaces:      []string{m.Space},
			SuggestedAs: m.Title,
			Preview:     fmt.Sprintf("- **%s**: %s", m.Title, strings.TrimSpace(m.Body)),
		})
	}

	sort.Slice(out, func(i, j int) bool {
		if out[i].Kind != out[j].Kind {
			return out[i].Kind < out[j].Kind
		}
		return out[i].ID < out[j].ID
	})
	return out
}

const maxSkillSlugLen = 64

type skillDraftFrontmatter struct {
	Name        string `yaml:"name"`
	Description string `yaml:"description"`
}

func cleanSingleLine(s string) string {
	s = strings.ReplaceAll(s, "\r\n", " ")
	s = strings.ReplaceAll(s, "\r", " ")
	s = strings.ReplaceAll(s, "\n", " ")
	return strings.TrimSpace(s)
}

// RenderSkillDraft formats a valid SKILL.md document from a procedure memory.
func RenderSkillDraft(slug, title, body string) string {
	name := cleanSingleLine(slug)
	desc := cleanSingleLine(title)
	if desc == "" {
		desc = name
	}
	var frontmatter string
	if fm, err := yaml.Marshal(skillDraftFrontmatter{Name: name, Description: desc}); err == nil {
		frontmatter = strings.TrimRight(string(fm), "\n")
	} else {
		frontmatter = fmt.Sprintf("name: %s\ndescription: %s", strconv.Quote(name), strconv.Quote(desc))
	}
	return fmt.Sprintf("---\n%s\n---\n\n# %s\n\n%s\n",
		frontmatter, desc, strings.TrimSpace(body))
}

func skillSlug(title, id string) string {
	var parts []string
	var cur strings.Builder
	for _, r := range strings.ToLower(title) {
		if (r >= 'a' && r <= 'z') || (r >= '0' && r <= '9') {
			cur.WriteRune(r)
		} else if cur.Len() > 0 {
			parts = append(parts, cur.String())
			cur.Reset()
		}
	}
	if cur.Len() > 0 {
		parts = append(parts, cur.String())
	}
	if len(parts) >= 2 {
		if len(parts) > 4 {
			parts = parts[:4]
		}
		slug := strings.Join(parts, "-")
		if len(slug) > maxSkillSlugLen {
			slug = strings.TrimRight(slug[:maxSkillSlugLen], "-_")
		}
		if slug != "" {
			return slug
		}
	}
	var cleanID strings.Builder
	for _, r := range strings.ToLower(id) {
		if (r >= 'a' && r <= 'z') || (r >= '0' && r <= '9') || r == '-' || r == '_' {
			cleanID.WriteRune(r)
		}
	}
	short := strings.Trim(cleanID.String(), "-_")
	if len(short) > 8 {
		short = short[:8]
	}
	if short == "" {
		short = "draft"
	}
	slug := "skill-" + short
	if len(slug) > maxSkillSlugLen {
		slug = slug[:maxSkillSlugLen]
	}
	return slug
}

func promoteWords(s string) map[string]struct{} {
	out := map[string]struct{}{}
	var word []rune
	var cjk []rune
	flushW := func() {
		if len(word) >= 2 {
			out[strings.ToLower(string(word))] = struct{}{}
		}
		word = word[:0]
	}
	flushC := func() {
		if len(cjk) == 1 {
			out[string(cjk)] = struct{}{}
		} else if len(cjk) > 1 {
			for i := 0; i < len(cjk)-1; i++ {
				out[string(cjk[i:i+2])] = struct{}{}
			}
		}
		cjk = cjk[:0]
	}
	for _, r := range s {
		switch {
		case unicode.Is(unicode.Han, r):
			flushW()
			cjk = append(cjk, r)
		case unicode.IsLetter(r) || unicode.IsDigit(r):
			flushC()
			word = append(word, r)
		default:
			flushW()
			flushC()
		}
	}
	flushW()
	flushC()
	return out
}

func promoteJaccard(a, b map[string]struct{}) float64 {
	if len(a) == 0 || len(b) == 0 {
		return 0
	}
	inter := 0
	for k := range a {
		if _, ok := b[k]; ok {
			inter++
		}
	}
	union := len(a) + len(b) - inter
	if union == 0 {
		return 0
	}
	return float64(inter) / float64(union)
}
