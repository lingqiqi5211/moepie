package library

import (
	"encoding/json"
	"os"
	"path/filepath"
	"runtime"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/yetone/magpie/internal/agent"
)

// theApp makes the Antigravity app an agent found here, beside agy, by the
// file only its own backend writes. It returns that file, whose removal is
// the app's uninstall.
func theApp(t *testing.T, h string) string {
	t.Helper()
	p := filepath.Join(h, ".gemini/antigravity/agyhub_summaries_proto.pb")
	write(t, p, "x")
	return p
}

// agyAt holds agy's version and the app's, as agyVersion reads them.
func agyAt(t *testing.T, versions map[string]string) {
	t.Helper()
	was := agyVersion
	agyVersion = func(a *agent.Agent) string { return versions[a.ID] }
	t.Cleanup(func() { agyVersion = was })
}

// onLinkOS makes the sync judge links as it does on that system.
func onLinkOS(t *testing.T, sys string) {
	t.Helper()
	old := linkOS
	linkOS = sys
	t.Cleanup(func() { linkOS = old })
}

// agyLinkedAsBefore gives Antigravity links as magpie did before #9867, to
// start from what an update finds; the func it returns ends that.
func agyLinkedAsBefore(t *testing.T) func() {
	t.Helper()
	old := linkBlind
	linkBlind = nil
	t.Cleanup(func() { linkBlind = old })
	return func() { linkBlind = old }
}

func mcpNames(t *testing.T, p string) map[string]bool {
	t.Helper()
	var f struct {
		MCPServers map[string]json.RawMessage `json:"mcpServers"`
	}
	if err := json.Unmarshal([]byte(read(t, p)), &f); err != nil {
		t.Fatalf("%v:\n%s", err, read(t, p))
	}
	m := map[string]bool{}
	for k := range f.MCPServers {
		m[k] = true
	}
	return m
}

// xuanwo on X: the Antigravity app, an agent of its own beside agy, is a
// target too, reading the same ~/.gemini/config (antigravity.google/docs/
// skills, /mcp: the App and the CLI share it), and in a project the same
// .agents folder.
func TestAntigravityAppTarget(t *testing.T) {
	h, cfg := antigravity(t)
	theApp(t, h)
	tg := targetByID("antigravity")
	if tg == nil || tg.MCP == nil || tg.MCP.Path != filepath.Join(cfg, "mcp_config.json") ||
		tg.Skills != filepath.Join(cfg, "skills") || tg.Instructions != filepath.Join(cfg, "GEMINI.md") {
		t.Fatalf("target: %+v", tg)
	}
	if ProjectSkillsDir("antigravity") != ".agents/skills" {
		t.Errorf("project skills: %q", ProjectSkillsDir("antigravity"))
	}
	for _, id := range []string{"agy", "antigravity"} {
		if ProjectMCPFile(id) != ".agents/mcp_config.json" {
			t.Errorf("project MCP file of %s: %q", id, ProjectMCPFile(id))
		}
	}
}

// izhidigua on X: Antigravity and agy read one mcp_config.json. With both
// ticked, the MCP router off and on again left an entry behind, and took
// the "magpie" entry the one wrote for a server of the user's own in the
// other, so it kept the servers direct. The user's own servers in the file
// are never touched, whatever is switched.
func TestAntigravitySharedMCPFile(t *testing.T) {
	h, cfg := antigravity(t)
	theApp(t, h)
	p := filepath.Join(cfg, "mcp_config.json")
	write(t, p, `{"mcpServers": {"mine": {"serverUrl": "https://mine.example/mcp"}}}`)
	both := []string{"agy", "antigravity"}
	for _, id := range both {
		if tg := targetByID(id); tg == nil || tg.MCP == nil || tg.MCP.Path != p {
			t.Fatalf("%s: %+v", id, tg)
		}
	}
	ok(t)(SaveServer("", Server{Name: "fs", Transport: "stdio", Command: "npx", Args: []string{"-y", "@mcp/fs"}, Agents: both}))
	ok(t)(SaveServer("", Server{Name: "web", Transport: "http", URL: "https://example.com/mcp", Agents: both}))
	t.Cleanup(hubStopAll)
	for round := 0; round < 2; round++ {
		ok(t)(SetMCPHub(true))
		if got := mcpNames(t, p); len(got) != 2 || !got[HubEntry] || !got["mine"] {
			t.Fatalf("round %d, router on: %v\n%s", round, got, read(t, p))
		}
		ok(t)(SetMCPHub(false))
		if got := mcpNames(t, p); len(got) != 3 || !got["fs"] || !got["web"] || !got["mine"] {
			t.Fatalf("round %d, router off: %v\n%s", round, got, read(t, p))
		}
	}
	l, err := Read(nil)
	if err != nil {
		t.Fatal(err)
	}
	for _, s := range l.Servers {
		if s.Hub == HubDirect {
			t.Errorf("%s kept direct", s.Name)
		}
	}
	// unticking one takes it from both, and nothing of the user's goes
	ok(t)(ServerAgents("fs", []string{"agy"}))
	ok(t)(ServerAgents("fs", nil))
	if got := mcpNames(t, p); got["fs"] || !got["web"] || !got["mine"] {
		t.Errorf("fs unticked: %v\n%s", got, read(t, p))
	}
	for _, s := range []string{"web", "fs"} {
		ok(t)(RemoveServer(s))
	}
	if got := mcpNames(t, p); len(got) != 1 || !got["mine"] {
		t.Errorf("both removed: %v\n%s", got, read(t, p))
	}
}

// With the app gone from here (uninstalled, its record left) and the user
// taking it off a server it still holds, the entry agy still reads in the
// file they shared stays, and so does the skill in their folder.
func TestAntigravityGoneAppLeavesWhatAgyReads(t *testing.T) {
	h, cfg := antigravity(t)
	app := theApp(t, h)
	p := filepath.Join(cfg, "mcp_config.json")
	write(t, p, `{"mcpServers": {"mine": {"serverUrl": "https://mine.example/mcp"}}}`)
	both := []string{"agy", "antigravity"}
	ok(t)(SaveServer("", Server{Name: "fs", Transport: "stdio", Command: "npx", Args: []string{"-y", "@mcp/fs"}, Agents: both}))
	skill(t, filepath.Join(h, "src", "pdf"), "pdf", "PDFs")
	ok(t)(InstallSkills(filepath.Join(h, "src"), []string{"pdf"}, both))
	if got := mcpNames(t, p); !got["fs"] || !got["mine"] {
		t.Fatalf("before: %v", got)
	}

	// the app is uninstalled: its folder and files go, magpie's record of
	// what it gave it stays
	os.RemoveAll(filepath.Dir(app))
	if targetByID("antigravity") != nil {
		t.Fatal("the app is still a target")
	}
	// what the user's click on its greyed chip sends: the app taken off
	ok(t)(ServerAgents("fs", []string{"agy"}))
	ok(t)(SkillAgents("pdf", []string{"agy"}))
	ok(t)(Sync())
	if got := mcpNames(t, p); !got["fs"] || !got["mine"] {
		t.Errorf("the app's go took what agy reads out of the file: %v\n%s", got, read(t, p))
	}
	if q := filepath.Join(cfg, "skills", "pdf"); !ours(q, "pdf") {
		t.Errorf("the app's go took agy's skill out: %s", q)
	}
	// and agy's own take-away still takes them out
	ok(t)(ServerAgents("fs", nil))
	ok(t)(SkillAgents("pdf", nil))
	if got := mcpNames(t, p); got["fs"] || !got["mine"] {
		t.Errorf("after agy: %v", got)
	}
	if _, err := os.Lstat(filepath.Join(cfg, "skills", "pdf")); !os.IsNotExist(err) {
		t.Errorf("the skill stays: %v", err)
	}
}

// The same with the router on, whose one entry is for the servers behind it:
// the gone app taken off its last one leaves the entry agy goes through.
func TestAntigravityGoneAppLeavesTheRoutersEntry(t *testing.T) {
	h, cfg := antigravity(t)
	app := theApp(t, h)
	p := filepath.Join(cfg, "mcp_config.json")
	ok(t)(SaveServer("", Server{Name: "fs", Transport: "stdio", Command: "npx", Args: []string{"-y", "@mcp/fs"}, Agents: []string{"agy", "antigravity"}}))
	t.Cleanup(hubStopAll)
	ok(t)(SetMCPHub(true))
	if got := mcpNames(t, p); !got[HubEntry] {
		t.Fatalf("before: %v", got)
	}
	os.RemoveAll(filepath.Dir(app))
	ok(t)(ServerAgents("fs", []string{"agy"}))
	if got := mcpNames(t, p); !got[HubEntry] {
		t.Errorf("the app's go took the router's entry agy reads: %v\n%s", got, read(t, p))
	}
	ok(t)(ServerAgents("fs", nil))
	if got := mcpNames(t, p); got[HubEntry] {
		t.Errorf("the entry stays with no server behind it: %v", got)
	}
}

// vizmoe42 on X: agy switched on in Instructions, and no GEMINI.md in
// ~/.gemini/config. The Antigravity app, here too and switched off, reads
// the same file, and its write took agy's part out again at once. One
// switched on keeps the file it shares with one switched off, whichever
// comes first; the one off doesn't call the part "edited"; and a file the
// old write left empty is written again by the next sync, the switch left
// as it was. The two are one row on the page, whichever is on.
func TestAntigravitySharedInstructionsFile(t *testing.T) {
	for _, on := range []string{"agy", "antigravity"} {
		t.Run(on, func(t *testing.T) {
			h, cfg := antigravity(t)
			theApp(t, h)
			p := filepath.Join(cfg, "GEMINI.md")
			for _, id := range []string{"agy", "antigravity"} {
				if tg := targetByID(id); tg == nil || tg.Instructions != p {
					t.Fatalf("%s: %+v", id, tg)
				}
			}
			write(t, p, "My own line.\n")
			want := "My own line.\n\n" + blockBegin + "\nUse tabs.\n" + blockEnd + "\n"
			shared := "Use tabs."
			ok(t)(SaveInstructions(InstructionsChange{Shared: &shared, Agents: []string{on}}))
			if s := read(t, p); s != want {
				t.Fatalf("after the switch:\n%q", s)
			}
			ok(t)(Sync())
			if s := read(t, p); s != want {
				t.Fatalf("after a sync:\n%q", s)
			}
			v, err := ReadInstructions()
			if err != nil {
				t.Fatal(err)
			}
			var rows []AgentInstructions
			for _, a := range v.Agents {
				if a.Agent == "agy" || a.Agent == "antigravity" {
					rows = append(rows, a)
				}
			}
			if len(rows) != 1 {
				t.Fatalf("rows of the one file: %+v", rows)
			}
			r := rows[0]
			if r.Agent != on || !r.On || r.Edited || r.Name != "Antigravity · Antigravity CLI" || len(r.Same) != 1 || r.Same[0] == on {
				t.Errorf("row %+v", r)
			}

			// as the old write left it: the part taken out, the user's line gone
			write(t, p, "")
			ok(t)(Sync())
			if s := read(t, p); s != blockBegin+"\nUse tabs.\n"+blockEnd+"\n" {
				t.Fatalf("a sync didn't write the emptied file again:\n%q", s)
			}

			// both off: the part goes
			ok(t)(SaveInstructions(InstructionsChange{Agents: []string{}}))
			if s := read(t, p); s != "" {
				t.Errorf("both off:\n%q", s)
			}
		})
	}
}

// ggbr on Discord: the Antigravity app and agy read one skills folder and
// one MCP file, ~/.gemini/config's, so they are one choice. Giving a
// skill or server to one gives it to both, switching it from one to the
// other keeps it for both, and taking it from one takes it from both; the
// file never loses the entry the other reads, not for a moment.
func TestAntigravityTwinsAreOneChoice(t *testing.T) {
	h, cfg := antigravity(t)
	theApp(t, h)
	if targetByID("antigravity") == nil || targetByID("agy") == nil {
		t.Fatalf("both aren't targets: %v", ids(Targets()))
	}
	both := []string{"agy", "antigravity"}
	agentsOf := func(kind, name string) []string {
		t.Helper()
		v, err := Read(nil)
		if err != nil {
			t.Fatal(err)
		}
		if kind == "skill" {
			for _, s := range v.Skills {
				if s.Name == name {
					return slices.Sorted(slices.Values(s.Agents))
				}
			}
		} else {
			for _, s := range v.Servers {
				if s.Name == name {
					return slices.Sorted(slices.Values(s.Agents))
				}
			}
		}
		t.Fatalf("no %s %s", kind, name)
		return nil
	}
	mcp := filepath.Join(cfg, "mcp_config.json")
	inFile := func() bool {
		t.Helper()
		if b, err := os.ReadFile(mcp); err != nil || len(b) == 0 {
			return false
		}
		return mcpNames(t, mcp)["fs"]
	}

	// the page draws them as one: each names the other
	v, err := Read(nil)
	if err != nil {
		t.Fatal(err)
	}
	for _, a := range v.Agents {
		switch a.ID {
		case "agy", "antigravity":
			other := "agy"
			if a.ID == "agy" {
				other = "antigravity"
			}
			if !slices.Equal(a.SameSkills, []string{other}) || !slices.Equal(a.SameMCP, []string{other}) {
				t.Errorf("%s: same skills %v, same MCP %v", a.ID, a.SameSkills, a.SameMCP)
			}
		case "goose":
			// ~/.agents/skills, which other agents read too, is no twin's
			if len(a.SameSkills) > 0 {
				t.Errorf("goose has twins: %v", a.SameSkills)
			}
		}
	}

	// skills
	skill(t, filepath.Join(h, "src", "pdf"), "pdf", "PDFs")
	ok(t)(InstallSkills(filepath.Join(h, "src"), []string{"pdf"}, []string{"antigravity"}))
	if a := agentsOf("skill", "pdf"); !slices.Equal(a, both) {
		t.Errorf("given to the app: %v, want both", a)
	}
	ok(t)(SkillAgents("pdf", []string{"agy"}))
	if a := agentsOf("skill", "pdf"); !slices.Equal(a, both) {
		t.Errorf("switched to agy: %v, want both", a)
	}
	ok(t)(SkillAgents("pdf", []string{"antigravity", "claude"}))
	if a := agentsOf("skill", "pdf"); !slices.Equal(a, []string{"agy", "antigravity", "claude"}) {
		t.Errorf("one of the two named: %v, want both and claude", a)
	}
	ok(t)(EverySkillAgents([]string{"agy"}, false))
	if a := agentsOf("skill", "pdf"); !slices.Equal(a, []string{"claude"}) {
		t.Errorf("all off for agy: %v, want only claude", a)
	}
	if _, err := os.Lstat(filepath.Join(cfg, "skills", "pdf")); !os.IsNotExist(err) {
		t.Errorf("the folder both read keeps the skill: %v", err)
	}

	// MCP
	ok(t)(SaveServer("", Server{Name: "fs", Transport: "stdio", Command: "npx", Args: []string{"-y", "@mcp/fs"}, Agents: []string{"antigravity"}}))
	if a := agentsOf("server", "fs"); !slices.Equal(a, both) || !inFile() {
		t.Errorf("given to the app: %v, in the file %v", a, inFile())
	}
	ok(t)(ServerAgents("fs", []string{"agy"}))
	if a := agentsOf("server", "fs"); !slices.Equal(a, both) || !inFile() {
		t.Errorf("switched to agy: %v, in the file %v", a, inFile())
	}
	r, err := Sync()
	if err != nil {
		t.Fatal(err)
	}
	if slices.Contains(r.Changed, "agy") || slices.Contains(r.Changed, "antigravity") {
		t.Errorf("a sync with nothing changed wrote %v", r.Changed)
	}
	ok(t)(EveryServerAgents([]string{"antigravity"}, false))
	if a := agentsOf("server", "fs"); len(a) != 0 || inFile() {
		t.Errorf("all off for the app: %v, in the file %v", a, inFile())
	}
	ok(t)(EveryServerAgents([]string{"agy"}, true))
	if a := agentsOf("server", "fs"); !slices.Equal(a, both) || !inFile() {
		t.Errorf("Turn all on for agy: %v, in the file %v", a, inFile())
	}

	// a list from before, ticked for one, keeps the entry for both
	func() {
		mu.Lock()
		defer mu.Unlock()
		l, err := load()
		if err != nil {
			t.Fatal(err)
		}
		l.server("fs").Agents = []string{"agy"}
		if err := l.save(); err != nil {
			t.Fatal(err)
		}
	}()
	for range 2 {
		ok(t)(Sync())
		if !inFile() {
			t.Fatal("a server ticked for agy alone left the file the app shares")
		}
	}
	r, err = Sync()
	if err != nil {
		t.Fatal(err)
	}
	if slices.Contains(r.Changed, "agy") || slices.Contains(r.Changed, "antigravity") {
		t.Errorf("one ticked for agy alone is written again on each sync: %v", r.Changed)
	}

	// a project's too
	skill(t, filepath.Join(h, "src", "pdf"), "pdf", "PDFs")
	ok(t)(InstallSkills(filepath.Join(h, "src"), []string{"pdf"}, nil))
	proj := filepath.Join(h, "proj")
	if err := os.MkdirAll(proj, 0o755); err != nil {
		t.Fatal(err)
	}
	ok(t)(AddProject(proj))
	ok(t)(ProjectSkill(proj, "pdf", []string{"antigravity"}))
	ok(t)(ProjectServer(proj, "fs", []string{"agy"}))
	func() {
		mu.Lock()
		defer mu.Unlock()
		l, err := load()
		if err != nil {
			t.Fatal(err)
		}
		p := l.project(proj)
		if a := slices.Sorted(slices.Values(p.Skills["pdf"])); !slices.Equal(a, both) {
			t.Errorf("project skill: %v", a)
		}
		if a := slices.Sorted(slices.Values(p.Servers["fs"])); !slices.Equal(a, both) {
			t.Errorf("project server: %v", a)
		}
	}()
}

// With the app alone here, agy is no twin of it: a skill given to the app
// is the app's alone, as before.
func TestAntigravityAloneHasNoTwin(t *testing.T) {
	h := sandbox(t)
	theApp(t, h)
	if targetByID("agy") != nil {
		t.Skip("agy is found here")
	}
	skill(t, filepath.Join(h, "src", "pdf"), "pdf", "PDFs")
	ok(t)(InstallSkills(filepath.Join(h, "src"), []string{"pdf"}, []string{"antigravity"}))
	v, err := Read(nil)
	if err != nil {
		t.Fatal(err)
	}
	for _, s := range v.Skills {
		if s.Name == "pdf" && !slices.Equal(s.Agents, []string{"antigravity"}) {
			t.Errorf("agents: %v", s.Agents)
		}
	}
	for _, a := range v.Agents {
		if a.ID == "antigravity" && (len(a.SameSkills) > 0 || len(a.SameMCP) > 0) {
			t.Errorf("twins with the app alone: %v %v", a.SameSkills, a.SameMCP)
		}
	}
	for _, a := range v.Instructions.Agents {
		if len(a.Same) > 0 {
			t.Errorf("%s shares its row: %v", a.Agent, a.Same)
		}
	}
}

// With the MCP router on, the app and agy share one router entry in the
// file they both read: written once, not over again by each on every
// sync, and backed up each time.
func TestAntigravityTwinsShareOneRouterEntry(t *testing.T) {
	h, cfg := antigravity(t)
	theApp(t, h)
	t.Cleanup(hubStopAll)
	ok(t)(SaveServer("", Server{Name: "fs", Transport: "stdio", Command: "npx", Args: []string{"-y", "@mcp/fs"}, Agents: []string{"antigravity"}}))
	ok(t)(SetMCPHub(true))
	p := filepath.Join(cfg, "mcp_config.json")
	if !strings.Contains(read(t, p), `"`+HubEntry+`"`) || !strings.Contains(read(t, p), "/hub/agy") {
		t.Fatalf("no router entry for agy:\n%s", read(t, p))
	}
	for i := range 2 {
		r, err := Sync()
		if err != nil {
			t.Fatal(err)
		}
		if slices.Contains(r.Changed, "agy") || slices.Contains(r.Changed, "antigravity") {
			t.Errorf("sync %d wrote the shared file again: %v\n%s", i, r.Changed, read(t, p))
		}
	}
}

// #8390: agy reads ~/.agents/skills from 1.5.16 (its CHANGELOG), and the
// Antigravity app from 2.36.0 at the latest (the reporter's). A skill kept
// there is theirs whatever is ticked, and no second link is made in
// ~/.gemini/config/skills; an older or unknown one is given its own as
// before. agy and the app read the one folder, so while either is older,
// both keep their own.
func TestAntigravityReadsSharedSkillsFromItsVersion(t *testing.T) {
	h, cfg := antigravity(t)
	os.RemoveAll(filepath.Join(h, ".config/goose"))
	os.Remove(filepath.Join(h, "bin/goose"))
	os.Remove(filepath.Join(h, "bin/goose.exe"))
	theApp(t, h)
	versions := map[string]string{"agy": "1.5.15", "antigravity": "2.35.9"}
	agyAt(t, versions)
	// copies or links, whichever the system gives: it is the entry that counts
	skill(t, filepath.Join(h, ".agents/skills", "orch"), "orch", "Orchestrate")
	own := filepath.Join(cfg, "skills", "orch")

	ok(t)(ImportSkill("orch"))
	ok(t)(SkillAgents("orch", []string{"claude", "agy", "antigravity"}))
	if !ours(own, "orch") {
		t.Error("agy before it read ~/.agents/skills hasn't its own entry")
	}
	if a := alwaysOf(t, "orch"); slices.Contains(a, "agy") || slices.Contains(a, "antigravity") {
		t.Errorf("always before: %v", a)
	}

	// the app alone at its version keeps the entry an older agy reads in
	// the same folder
	versions["antigravity"] = "2.36.0"
	ok(t)(Sync())
	if !ours(own, "orch") {
		t.Error("an older agy lost its skill to the app's version")
	}
	if a := alwaysOf(t, "orch"); slices.Contains(a, "agy") || slices.Contains(a, "antigravity") {
		t.Errorf("always with only the app at its version: %v", a)
	}

	versions["agy"] = "1.5.16"
	ok(t)(Sync())
	if _, err := os.Lstat(own); !os.IsNotExist(err) {
		t.Errorf("agy reads ~/.agents/skills now, yet keeps a second entry: %v", err)
	}
	if a := alwaysOf(t, "orch"); !slices.Contains(a, "agy") || !slices.Contains(a, "antigravity") || slices.Contains(a, "claude") {
		t.Errorf("always: %v", a)
	}

	// a version not known is taken as an older one, as before
	versions["agy"], versions["antigravity"] = "", ""
	ok(t)(Sync())
	if !ours(own, "orch") || slices.Contains(alwaysOf(t, "orch"), "agy") {
		t.Error("an agy of no known version isn't as before")
	}
}

// #9867 (kanshenmekanbiu on X): agy 1.5.29 on macOS refuses a read_file of
// a skill's SKILL.md through magpie's symlink in ~/.gemini/config/skills,
// and reads the same file at its real path, or a real folder there. So
// Antigravity, the app and agy alike, is given marked copies on every
// system: the links an update finds become copies, an edit the user made
// in one goes to the library and to every agent rather than being copied
// over, a change in the library is copied again, and Claude Code keeps its
// links.
func TestAgyGetsCopiesOnEverySystem(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("magpie's link on Windows may be a junction, which agy is given copies for already")
	}
	for _, sys := range []string{"darwin", "linux"} {
		t.Run(sys, func(t *testing.T) {
			h, cfg := antigravity(t)
			theApp(t, h)
			onLinkOS(t, sys)
			agyAt(t, map[string]string{"agy": "1.5.30"})
			src := filepath.Join(h, "src/skills")
			skill(t, filepath.Join(src, "pdf"), "pdf", "Read PDFs")
			skill(t, filepath.Join(src, "xlsx"), "xlsx", "Edit spreadsheets")
			linkedBefore := agyLinkedAsBefore(t)
			ok(t)(InstallSkills(src, []string{"pdf", "xlsx"}, []string{"agy", "claude"}))
			ag, cl := filepath.Join(cfg, "skills"), filepath.Join(h, ".claude/skills")
			if !isLink(t, filepath.Join(ag, "pdf")) {
				t.Fatal("no link of the old kind to start from")
			}
			linkedBefore()

			for _, id := range []string{"agy", "antigravity"} {
				if tg := targetByID(id); tg == nil || !tg.Copy {
					t.Fatalf("%s on %s: %+v", id, sys, tg)
				}
			}
			if tg := targetByID("claude"); tg == nil || tg.Copy {
				t.Fatalf("claude on %s: %+v", sys, tg)
			}
			// the update's first sync
			ok(t)(Sync())
			for _, n := range []string{"pdf", "xlsx"} {
				if p := filepath.Join(ag, n); isLink(t, p) || !ours(p, n) {
					t.Fatalf("agy's %s isn't magpie's copy after the update", n)
				}
				if !isLink(t, filepath.Join(cl, n)) {
					t.Fatalf("Claude Code's %s isn't a link", n)
				}
			}
			v, err := Read(nil)
			if err != nil {
				t.Fatal(err)
			}
			for _, a := range v.Agents {
				switch a.ID {
				case "agy", "antigravity":
					if !a.MustCopy || a.How != HowCopy {
						t.Errorf("%s: must copy %v, how %q", a.ID, a.MustCopy, a.How)
					}
				case "claude":
					if a.MustCopy || a.How != HowLink {
						t.Errorf("claude: must copy %v, how %q", a.MustCopy, a.How)
					}
				}
			}

			// the user edits agy's copy, then syncs (twice: the next start)
			time.Sleep(20 * time.Millisecond)
			write(t, filepath.Join(ag, "pdf/SKILL.md"), "---\nname: pdf\ndescription: Edited in agy\n---\n")
			for range 2 {
				ok(t)(Sync())
				for _, p := range []string{filepath.Join(ag, "pdf"), filepath.Join(cl, "pdf"), filepath.Join(src, "pdf")} {
					if s := read(t, filepath.Join(p, "SKILL.md")); !strings.Contains(s, "Edited in agy") {
						t.Fatalf("%s after a sync:\n%s", p, s)
					}
				}
				if p := filepath.Join(ag, "pdf"); isLink(t, p) || !ours(p, "pdf") {
					t.Fatal("agy's edited pdf isn't magpie's copy any more")
				}
			}

			// the library's changes: behind till a sync, then copied again
			time.Sleep(20 * time.Millisecond)
			write(t, filepath.Join(src, "xlsx/SKILL.md"), "---\nname: xlsx\ndescription: Changed\n---\n")
			v, err = Read(nil)
			if err != nil {
				t.Fatal(err)
			}
			for _, s := range v.Skills {
				if s.Name == "xlsx" && !slices.Contains(s.Behind, "agy") {
					t.Errorf("xlsx behind: %v", s.Behind)
				}
			}
			ok(t)(Sync())
			if s := read(t, filepath.Join(ag, "xlsx/SKILL.md")); !strings.Contains(s, "Changed") {
				t.Errorf("agy's xlsx wasn't copied again:\n%s", s)
			}
		})
	}
}

// The links an update finds in agy's folder are replaced by copies, and
// a folder of the user's own by a skill's name is never written over:
// it is said, and stays as it is, with its files.
func TestAgyCopiesReplaceLinksNotTheUsersFolders(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("magpie's link on Windows may be a junction")
	}
	h, cfg := antigravity(t)
	onLinkOS(t, "linux")
	src := filepath.Join(h, "src/skills")
	skill(t, filepath.Join(src, "pdf"), "pdf", "Read PDFs")
	skill(t, filepath.Join(src, "xlsx"), "xlsx", "Edit spreadsheets")
	linkedBefore := agyLinkedAsBefore(t)
	ok(t)(InstallSkills(src, []string{"pdf"}, []string{"agy"}))
	ag := filepath.Join(cfg, "skills")
	if !isLink(t, filepath.Join(ag, "pdf")) {
		t.Fatal("no link of the old kind to start from")
	}
	linkedBefore()
	// the user's own xlsx, not magpie's, is in the folder before the
	// library gives one
	own := filepath.Join(ag, "xlsx")
	write(t, filepath.Join(own, "SKILL.md"), "---\nname: xlsx\ndescription: Mine, not the library's\n---\n")
	write(t, filepath.Join(own, "notes.txt"), "keep me")
	res, err := InstallSkills(src, []string{"xlsx"}, []string{"agy"})
	if err != nil {
		t.Fatal(err)
	}
	if p := filepath.Join(ag, "pdf"); isLink(t, p) || !ours(p, "pdf") {
		t.Errorf("the link isn't replaced by magpie's copy")
	}
	var said bool
	for _, p := range res.Problems {
		said = said || p.What == "skill:xlsx"
	}
	if !said {
		t.Errorf("the user's own xlsx wasn't said: %+v", res.Problems)
	}
	if ours(own, "xlsx") || isLink(t, own) || read(t, filepath.Join(own, "notes.txt")) != "keep me" ||
		!strings.Contains(read(t, filepath.Join(own, "SKILL.md")), "Mine, not the library's") {
		t.Error("the user's own folder was written over")
	}
	// unticking it, or removing the skill, leaves that folder too
	ok(t)(SkillAgents("xlsx", nil))
	ok(t)(RemoveSkill("xlsx"))
	if read(t, filepath.Join(own, "notes.txt")) != "keep me" {
		t.Error("taking the skill away took the user's own folder")
	}
}

// A project skill ticked for Antigravity is a copy on every system (#7506,
// jinpwng on X: agy lists a copied folder in <project>/.agents/skills and
// not the symlink), the app taken with agy, and a link again once
// Antigravity is unticked; an edit made in the copy goes to the library.
func TestAgyProjectSkillIsACopyOffWindows(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("magpie's link on Windows may be a junction")
	}
	_, proj := projectLib(t)
	onLinkOS(t, "darwin")
	ok(t)(ProjectSkill(proj, "pdf", []string{"agy", "claude"}))
	sh, cl := filepath.Join(proj, ".agents/skills/pdf"), filepath.Join(proj, ".claude/skills/pdf")
	if isLink(t, sh) || !ours(sh, "pdf") || !isLink(t, cl) {
		t.Fatalf("agy's isn't magpie's copy, or Claude Code's isn't a link: %v %v", isLink(t, sh), isLink(t, cl))
	}
	ok(t)(ProjectSkill(proj, "pdf", []string{"claude", "codex"}))
	if !isLink(t, sh) || !ours(sh, "pdf") {
		t.Errorf("Codex's .agents/skills/pdf isn't a link once Antigravity is unticked")
	}
	ok(t)(ProjectSkill(proj, "pdf", []string{"antigravity"}))
	if isLink(t, sh) || !ours(sh, "pdf") {
		t.Errorf("the app's .agents/skills/pdf isn't a copy")
	}
	time.Sleep(20 * time.Millisecond)
	write(t, filepath.Join(sh, "SKILL.md"), "---\nname: pdf\ndescription: Edited in the project\n---\n")
	ok(t)(Sync())
	ok(t)(Sync())
	if s := read(t, filepath.Join(skillDir("pdf"), "SKILL.md")); !strings.Contains(s, "Edited in the project") {
		t.Errorf("the project's edit didn't reach the library:\n%s", s)
	}
	if isLink(t, sh) || !ours(sh, "pdf") || !strings.Contains(read(t, filepath.Join(sh, "SKILL.md")), "Edited in the project") {
		t.Error("the project's copy was made again over its edit")
	}
}

// Windows without the right to make a symlink links by junction, which
// agy, the app and Crush skip (#5107, #6610): copies there, and links
// again on a system where a link does for Crush.
func TestJunctionBlindAgentsGetCopies(t *testing.T) {
	h, _ := antigravity(t)
	theApp(t, h)
	onLinkOS(t, "windows")
	for _, id := range []string{"agy", "antigravity", "crush"} {
		if tg := targetByID(id); tg == nil || !tg.Copy {
			t.Errorf("%s on Windows: %+v", id, tg)
		}
	}
	if tg := targetByID("claude"); tg == nil || tg.Copy {
		t.Errorf("claude on Windows: %+v", tg)
	}
	onLinkOS(t, "linux")
	if tg := targetByID("crush"); tg == nil || tg.Copy {
		t.Errorf("crush on Linux: %+v", tg)
	}
}

// Antigravity gets copies in a WSL distro too, not links to magpie's copy
// there.
func TestWSLAgyGetsCopies(t *testing.T) {
	sandbox(t)
	root := t.TempDir()
	dh := filepath.Join(root, "home", "me")
	write(t, filepath.Join(dh, ".gemini/antigravity-cli/settings.json"), "{}\n")
	write(t, filepath.Join(dh, ".claude/settings.json"), "{}\n")
	t.Cleanup(agent.FakeWSL(map[string]string{
		"Ubuntu-24.04": "home:/home/me\nbin:agy /home/me/.local/bin/agy\ndir:.gemini/antigravity-cli\ndir:.claude\n",
	}, map[string]string{"Ubuntu-24.04": root}))
	tg := targetByID("agy@wsl:Ubuntu-24.04")
	if tg == nil {
		t.Fatalf("WSL agy isn't a target: %v", ids(Targets()))
	}
	if !tg.Copy {
		t.Fatalf("WSL agy: %+v", tg)
	}
}

// jiangnan_ on X: a project's servers had no Antigravity chip, while the
// library gave it servers user-wide. agy 1.5.15 starts the servers in the
// project's .agents/mcp_config.json, in its user-wide file's shape: one
// file for agy and the app, the user's servers and comments in it kept,
// and nothing written to ~/.gemini/config.
func TestAgyProjectServers(t *testing.T) {
	h, proj := mcpProject(t)
	f := filepath.Join(proj, ".agents", "mcp_config.json")
	write(t, f, `{
  // the team's own
  "mcpServers": {"linear": {"serverUrl": "https://mcp.linear.app/mcp"}}
}
`)
	for _, id := range []string{"agy", "antigravity"} {
		if ProjectMCPFile(id) != ".agents/mcp_config.json" {
			t.Fatalf("ProjectMCPFile(%s) = %q", id, ProjectMCPFile(id))
		}
	}
	ok(t)(ProjectServer(proj, "fs", []string{"agy"}))
	ok(t)(ProjectServer(proj, "docs", []string{"agy", "antigravity"}))
	s := servers(t, f, "mcpServers")
	if fs, _ := s["fs"].(map[string]any); fs["command"] != "npx" || fs["type"] != nil {
		t.Errorf("fs: %v", fs)
	}
	if d, _ := s["docs"].(map[string]any); d["serverUrl"] != "https://docs.example/mcp" {
		t.Errorf("docs: %v", d)
	}
	if s["linear"] == nil || !strings.Contains(read(t, f), "// the team's own") {
		t.Errorf("the user's lost:\n%s", read(t, f))
	}
	if _, err := os.Stat(filepath.Join(h, ".gemini", "config", "mcp_config.json")); err == nil {
		t.Error("the user-wide mcp_config.json was written")
	}
	ok(t)(RemoveProject(proj, false))
	if s := servers(t, f, "mcpServers"); len(s) != 1 || s["linear"] == nil {
		t.Errorf("after:\n%s", read(t, f))
	}
}

// a project with no .agents gets one made, and it goes with magpie's last
// server
func TestAgyProjectServersMadeFile(t *testing.T) {
	_, proj := mcpProject(t)
	ok(t)(ProjectServer(proj, "fs", []string{"antigravity"}))
	f := filepath.Join(proj, ".agents", "mcp_config.json")
	if servers(t, f, "mcpServers")["fs"] == nil {
		t.Fatalf("fs not written:\n%s", read(t, f))
	}
	if g := read(t, filepath.Join(proj, ".gitignore")); !strings.Contains(g, "/.agents/mcp_config.json\n") {
		t.Errorf(".gitignore:\n%s", g)
	}
	ok(t)(ProjectServer(proj, "fs", nil))
	gone(t, f)
}
