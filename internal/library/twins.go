package library

import (
	"path/filepath"
	"slices"
)

// Twins are agents that read the very same skills folder, or the very
// same MCP file: Antigravity's app and agy, its CLI, both in
// ~/.gemini/config. Whatever is given to one is the other's too, so the
// library treats them as one choice (ggbr on Discord): the page shows
// one switch for both, what is given to one is given to both, and what
// is taken from one is taken from both.
//
// ~/.agents/skills is no twin's folder: the agents that read it (Goose,
// Kimi Code) are each their own choice, which the page says through
// SkillsAlso as before.

// sameWith fills each target's SameSkills and SameMCP from the others.
func sameWith(ts []*Target) {
	shared := realDir(sharedSkillsDir())
	skills := make([]string, len(ts))
	for i, t := range ts {
		if t.Skills != "" {
			if r := realDir(t.Skills); r != shared {
				skills[i] = r
			}
		}
	}
	for i, t := range ts {
		t.SameSkills, t.SameMCP = nil, nil
		for j, o := range ts {
			if i == j || o.Agent.ID == t.Agent.ID {
				continue
			}
			if skills[i] != "" && skills[i] == skills[j] {
				t.SameSkills = append(t.SameSkills, o.Agent.ID)
			}
			if t.MCP != nil && o.MCP != nil && t.MCP.Format == o.MCP.Format && filepath.Clean(t.MCP.Path) == filepath.Clean(o.MCP.Path) {
				t.SameMCP = append(t.SameMCP, o.Agent.ID)
			}
		}
	}
}

// twinGroups are the groups of twins among ts, by what they share:
// "skills" or "mcp".
func twinGroups(ts []*Target, kind string) [][]string {
	var out [][]string
	seen := map[string]bool{}
	for _, t := range ts {
		same := t.SameSkills
		if kind == "mcp" {
			same = t.SameMCP
		}
		if len(same) == 0 || seen[t.Agent.ID] {
			continue
		}
		g := append([]string{t.Agent.ID}, same...)
		for _, id := range g {
			seen[id] = true
		}
		out = append(out, g)
	}
	return out
}

// twinsWhole gives each skill and server, the library's and each
// project's, to every twin of an agent it names, all the agents found:
// one can't have it without the other, and the page shows them as one.
// Taking it from one takes it from both only when the list names
// neither, which withTwins does for a change that takes it from some. A
// list from before the twins were one choice, ticked for one, is made
// whole on the next sync: the file both read had it for both already.
func (l *Library) twinsWhole(all []*Target) {
	skills, mcp := twinGroups(all, "skills"), twinGroups(all, "mcp")
	if len(skills) == 0 && len(mcp) == 0 {
		return
	}
	whole := func(ids *[]string, gs [][]string) {
		if next, ok := alike(*ids, gs); ok {
			*ids = next
		}
	}
	for _, s := range l.Skills {
		whole(&s.Agents, skills)
	}
	for _, s := range l.MCP {
		whole(&s.Agents, mcp)
	}
	pskills, pmcp := projectTwins(skills, "skills"), projectTwins(mcp, "mcp")
	for _, p := range l.Projects {
		for name, ids := range p.Skills {
			whole(&ids, pskills)
			p.Skills[name] = ids
		}
		for name, ids := range p.Servers {
			whole(&ids, pmcp)
			p.Servers[name] = ids
		}
	}
}

// projectTwins are the groups whose agents read one folder (skills) or
// file (mcp) in a project too.
func projectTwins(gs [][]string, kind string) [][]string {
	where := ProjectSkillsDir
	if kind == "mcp" {
		where = ProjectMCPFile
	}
	var out [][]string
	for _, g := range gs {
		w := where(g[0])
		if w != "" && !slices.ContainsFunc(g, func(id string) bool { return where(id) != w }) {
			out = append(out, g)
		}
	}
	return out
}

// alike is after with each group whole when it names any of its agents:
// one can't be given a skill or server, or have it taken away, without
// the other. False when nothing needs to change.
func alike(after []string, groups [][]string) ([]string, bool) {
	next := slices.Clone(after)
	for _, g := range groups {
		if !slices.ContainsFunc(g, func(id string) bool { return slices.Contains(after, id) }) {
			continue
		}
		for _, id := range g {
			if !slices.Contains(next, id) {
				next = append(next, id)
			}
		}
	}
	if len(next) == len(after) {
		return nil, false
	}
	slices.Sort(next)
	return next, true
}

// withTwins is agents with their twins, for a change that takes
// something from them: taking it from agy takes it from the app too.
func withTwins(agents []string, kind string) []string {
	out := slices.Clone(agents)
	for _, g := range twinGroups(Targets(), kind) {
		if slices.ContainsFunc(g, func(id string) bool { return slices.Contains(agents, id) }) {
			for _, id := range g {
				if !slices.Contains(out, id) {
					out = append(out, id)
				}
			}
		}
	}
	return out
}

// hubID is the agent the router's entry in t's MCP file is for: of
// twins, the first by id, for the one entry they share to be written
// once, not over again by each (gateway.HubMCPPath<agent>).
func hubID(t *Target) string {
	id := t.Agent.ID
	for _, o := range t.SameMCP {
		id = min(id, o)
	}
	return id
}

// sharerWrote is whether another agent reading the very file t does has
// name down as written by magpie: Antigravity and agy share
// ~/.gemini/config/mcp_config.json, and the entry the one wrote there is
// magpie's for the other too, not a server of the user's own
// (izhidigua on X).
func (l *Library) sharerWrote(t *Target, name string) bool {
	for _, other := range t.SameMCP {
		if a := l.Applied[other]; a != nil && slices.Contains(a.MCP, name) {
			return true
		}
	}
	return false
}

// sharerKeeps is whether another agent reading the very file t does
// still has the server name ticked: taking it out of the file for t's
// agent alone would take it from that agent too. Antigravity's app and
// agy are twins and are ticked together, but one of them may be gone from
// here (uninstalled) with its record left, and then only the other is
// reading the file.
func (l *Library) sharerKeeps(t *Target, name string, all []*Target) bool {
	if t.MCP == nil {
		return false
	}
	s := l.server(name)
	// the router's entry is no server of the library's: an agent keeps it
	// while it has a server behind it
	router := s == nil && name == HubEntry && l.MCPHub
	if s == nil && !router {
		return false
	}
	has := func(id string) bool {
		if router {
			return slices.ContainsFunc(l.MCP, func(s *Server) bool { return slices.Contains(s.Agents, id) && inHub(s, id) })
		}
		return slices.Contains(s.Agents, id)
	}
	for _, o := range all {
		if o == t || o.Gone || o.Agent.ID == t.Agent.ID || o.MCP == nil || o.MCP.Format != t.MCP.Format || filepath.Clean(o.MCP.Path) != filepath.Clean(t.MCP.Path) {
			continue
		}
		if has(o.Agent.ID) {
			return true
		}
	}
	return false
}
