package cli

import (
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"time"

	"github.com/yetone/magpie/internal/contextops"
	"github.com/yetone/magpie/internal/gateway"
	"github.com/yetone/magpie/internal/library"
	"github.com/yetone/magpie/internal/memgraph"
	"github.com/yetone/magpie/internal/sessions"
)

const memUsage = `usage: moepie mem — lightweight local memory & knowledge-graph CLI (0 MB resident)

  moepie mem search <query> [--space <s>] [--with-links] [--limit 10] [--json]
  moepie mem context [--cwd <dir>] [--limit 12] [--json]
  moepie mem show <id> [--json]
  moepie mem graph <id> [--depth 2] [--json]
  moepie mem add --title <t> --body <b> [--space <s>] [--kind <k>] [--tags a,b] [--importance 0.7]
  moepie mem evolve <old-id> --title <t> --body <b> [--note <n>]
  moepie mem link <src-id> <dst-id> <rel> [--note <n>]
  moepie mem archive <id> [--unarchive]
  moepie mem inbox [--json]
  moepie mem review <inbox-id> <evolve|keep|coexist|dismiss>
  moepie mem import <claude-mem|markdown> [path]
  moepie mem status [--json]
  moepie mem reindex
`

const contextCLIUsage = `usage: moepie context — cross-asset context review & dry-run cleanup CLI

  moepie context review [--days 7] [--agent <id>] [--markdown] [--json]
  moepie context clean --dry-run [--json]
`

// memCmd runs the zero-resident memory CLI on the fast path (no startup probes).
func memCmd(args []string) error {
	if len(args) == 0 || args[0] == "-h" || args[0] == "--help" || args[0] == "help" {
		fmt.Print(memUsage)
		return nil
	}
	sub, rest := args[0], args[1:]
	switch sub {
	case "search", "s":
		return memSearchCmd(rest)
	case "context", "ctx":
		return memContextCmd(rest)
	case "show":
		return memShowCmd(rest)
	case "graph", "g":
		return memGraphCmd(rest)
	case "add":
		return memAddCmd(rest)
	case "evolve":
		return memEvolveCmd(rest)
	case "link":
		return memLinkCmd(rest)
	case "archive":
		return memArchiveCmd(rest)
	case "inbox":
		return memInboxCmd(rest)
	case "review":
		return memReviewCmd(rest)
	case "import":
		return memImportCmd(rest)
	case "status":
		return memStatusCmd(rest)
	case "reindex":
		st, err := memgraph.Reindex()
		if err != nil {
			return err
		}
		fmt.Printf("reindexed %d memories (updated=%d removed=%d broken=%d)\n", st.Total, st.Updated, st.Removed, len(st.Broken))
		return nil
	default:
		return fmt.Errorf("unknown mem command %q (run `moepie mem --help`)", sub)
	}
}

func memSearchCmd(args []string) error {
	fs := flag.NewFlagSet("mem search", flag.ContinueOnError)
	space := fs.String("space", "", "filter by space")
	kind := fs.String("kind", "", "filter by kind")
	status := fs.String("status", memgraph.StatusActive, "active|superseded|archived|all")
	limit := fs.Int("limit", 10, "max hits")
	withLinks := fs.Bool("with-links", false, "include direct graph edges")
	asJSON := fs.Bool("json", false, "emit JSON")
	if err := parseFlexible(fs, args); err != nil {
		return err
	}
	q := strings.TrimSpace(strings.Join(fs.Args(), " "))
	res, err := memgraph.Search(memgraph.SearchQuery{
		Text:      q,
		Space:     *space,
		Kind:      *kind,
		Status:    *status,
		Limit:     *limit,
		WithLinks: *withLinks,
		TrackUse:  q != "",
	})
	if err != nil {
		return err
	}
	if *asJSON {
		return writeCLIJSON(res)
	}
	if len(res.Hits) == 0 {
		fmt.Println("No matching memories.")
		return nil
	}
	for _, h := range res.Hits {
		m := h.Memory
		tags := ""
		if len(m.Tags) > 0 {
			tags = " [" + strings.Join(m.Tags, ", ") + "]"
		}
		fmt.Printf("%s | %s | %s | %s%s\n", m.ID, m.Space, m.Kind, m.Title, tags)
		if body := strings.Join(strings.Fields(m.Body), " "); body != "" {
			if len([]rune(body)) > 140 {
				body = string([]rune(body)[:140]) + "…"
			}
			fmt.Printf("    %s\n", body)
		}
		for _, lk := range h.DirectLinks {
			if lk.SrcID == m.ID {
				fmt.Printf("    -> [%s] %s %s\n", lk.Rel, lk.DstID, lk.DstTitle)
			} else {
				fmt.Printf("    <- [%s] %s %s\n", lk.Rel, lk.SrcID, lk.SrcTitle)
			}
		}
	}
	return nil
}

func memContextCmd(args []string) error {
	fs := flag.NewFlagSet("mem context", flag.ContinueOnError)
	cwd := fs.String("cwd", "", "workspace directory")
	limit := fs.Int("limit", 12, "max items")
	asJSON := fs.Bool("json", false, "emit JSON")
	if err := parseFlexible(fs, args); err != nil {
		return err
	}
	dir := strings.TrimSpace(*cwd)
	if dir == "" {
		dir, _ = os.Getwd()
	}
	if abs, err := filepath.Abs(dir); err == nil {
		dir = abs
	}
	space := memgraph.NormalizeSpace(filepath.Base(dir))
	lim := *limit
	if lim <= 0 {
		lim = 12
	}
	resProj, err := memgraph.Search(memgraph.SearchQuery{Space: space, Status: memgraph.StatusActive, Limit: lim, WithLinks: true})
	if err != nil {
		return err
	}
	hits := resProj.Hits
	if space != memgraph.GlobalSpace {
		globLim := max(1, lim/2)
		resGlob, err := memgraph.Search(memgraph.SearchQuery{Space: memgraph.GlobalSpace, Status: memgraph.StatusActive, Limit: globLim, WithLinks: true})
		if err != nil {
			return err
		}
		hits = append(hits, resGlob.Hits...)
	}
	if *asJSON {
		return writeCLIJSON(map[string]any{"space": space, "hits": hits})
	}
	fmt.Printf("Context memories (space=%s + global):\n", space)
	for _, h := range hits {
		fmt.Printf("- [%s/%s] %s (%s): %s\n", h.Memory.Space, h.Memory.Kind, h.Memory.Title, h.Memory.ID, strings.Join(strings.Fields(h.Memory.Body), " "))
	}
	return nil
}

func memShowCmd(args []string) error {
	fs := flag.NewFlagSet("mem show", flag.ContinueOnError)
	asJSON := fs.Bool("json", false, "emit JSON")
	if err := parseFlexible(fs, args); err != nil {
		return err
	}
	if fs.NArg() == 0 {
		return errors.New("memory id is required")
	}
	m, err := memgraph.Get(fs.Arg(0))
	if err != nil {
		return err
	}
	if *asJSON {
		return writeCLIJSON(m)
	}
	fmt.Printf("# %s\nID: %s | Space: %s | Kind: %s | Status: %s | Imp: %.2f | Fixed: %v\nFile: %s\n\n%s\n",
		m.Title, m.ID, m.Space, m.Kind, m.Status, m.Importance, m.Fixed, m.FilePath, m.Body)
	for _, lk := range m.Links {
		fmt.Printf("  -> [%s] %s %s\n", lk.Rel, lk.Target, lk.Note)
	}
	return nil
}

func memGraphCmd(args []string) error {
	fs := flag.NewFlagSet("mem graph", flag.ContinueOnError)
	depth := fs.Int("depth", 2, "traversal depth")
	space := fs.String("space", "", "space filter when no root id")
	asJSON := fs.Bool("json", false, "emit JSON")
	if err := parseFlexible(fs, args); err != nil {
		return err
	}
	root := ""
	if fs.NArg() > 0 {
		root = fs.Arg(0)
	}
	gr, err := memgraph.TraverseGraph(root, *space, *depth)
	if err != nil {
		return err
	}
	if *asJSON {
		return writeCLIJSON(gr)
	}
	fmt.Printf("Graph (%d nodes, %d edges):\n", len(gr.Nodes), len(gr.Edges))
	for _, n := range gr.Nodes {
		fmt.Printf("  [%s] %s (%s/%s, status=%s)\n", n.ID, n.Title, n.Space, n.Kind, n.Status)
	}
	for _, e := range gr.Edges {
		fmt.Printf("  %s -[%s]-> %s %s\n", e.SrcID, e.Rel, e.DstID, e.Note)
	}
	return nil
}

func memAddCmd(args []string) error {
	fs := flag.NewFlagSet("mem add", flag.ContinueOnError)
	title := fs.String("title", "", "memory title")
	body := fs.String("body", "", "memory body")
	space := fs.String("space", memgraph.GlobalSpace, "space name")
	kind := fs.String("kind", memgraph.KindFact, "memory kind")
	tags := fs.String("tags", "", "comma-separated tags")
	imp := fs.Float64("importance", 0.65, "importance 0..1")
	if err := parseFlexible(fs, args); err != nil {
		return err
	}
	var tagList []string
	if strings.TrimSpace(*tags) != "" {
		tagList = strings.Split(*tags, ",")
	}
	m, _, err := memgraph.Save(memgraph.SaveInput{
		Title:      *title,
		Body:       *body,
		Space:      *space,
		Kind:       *kind,
		Tags:       tagList,
		Importance: *imp,
		ByUser:     true,
	})
	if err != nil {
		return err
	}
	fmt.Printf("saved %s (%s)\n", m.ID, m.FilePath)
	return nil
}

func memEvolveCmd(args []string) error {
	fs := flag.NewFlagSet("mem evolve", flag.ContinueOnError)
	title := fs.String("title", "", "new title")
	body := fs.String("body", "", "new body")
	note := fs.String("note", "", "evolution note")
	if err := parseFlexible(fs, args); err != nil {
		return err
	}
	if fs.NArg() == 0 {
		return errors.New("old memory id is required")
	}
	created, old, err := memgraph.Evolve(fs.Arg(0), memgraph.SaveInput{
		Title:  *title,
		Body:   *body,
		ByUser: true,
	}, *note)
	if err != nil {
		return err
	}
	fmt.Printf("evolved %s -> %s\n", old.ID, created.ID)
	return nil
}

func memLinkCmd(args []string) error {
	fs := flag.NewFlagSet("mem link", flag.ContinueOnError)
	note := fs.String("note", "", "edge note")
	if err := parseFlexible(fs, args); err != nil {
		return err
	}
	if fs.NArg() < 3 {
		return errors.New("usage: moepie mem link <src-id> <dst-id> <rel> [--note ...]")
	}
	_, err := memgraph.AddLink(fs.Arg(0), fs.Arg(1), fs.Arg(2), *note)
	if err != nil {
		return err
	}
	fmt.Printf("linked %s -[%s]-> %s\n", fs.Arg(0), memgraph.NormalizeRel(fs.Arg(2)), fs.Arg(1))
	return nil
}

func memArchiveCmd(args []string) error {
	fs := flag.NewFlagSet("mem archive", flag.ContinueOnError)
	unarchive := fs.Bool("unarchive", false, "restore from archive")
	if err := parseFlexible(fs, args); err != nil {
		return err
	}
	if fs.NArg() == 0 {
		return errors.New("memory id is required")
	}
	st := memgraph.StatusArchived
	if *unarchive {
		st = memgraph.StatusActive
	}
	n, err := memgraph.SetStatus([]string{fs.Arg(0)}, st, true)
	if err != nil {
		return err
	}
	fmt.Printf("updated %d memory to %s\n", n, st)
	return nil
}

func memInboxCmd(args []string) error {
	fs := flag.NewFlagSet("mem inbox", flag.ContinueOnError)
	asJSON := fs.Bool("json", false, "emit JSON")
	if err := parseFlexible(fs, args); err != nil {
		return err
	}
	items, err := memgraph.ListInbox()
	if err != nil {
		return err
	}
	if *asJSON {
		return writeCLIJSON(items)
	}
	if len(items) == 0 {
		fmt.Println("Conflict inbox is empty.")
		return nil
	}
	for _, it := range items {
		fmt.Printf("%s | conflicts with %s (%s)\n  new: %s\n  reason: %s\n", it.ID, it.ConflictID, it.ConflictTitle, it.Candidate.Title, it.Reason)
	}
	return nil
}

func memReviewCmd(args []string) error {
	if len(args) < 2 {
		return errors.New("usage: moepie mem review <inbox-id> <evolve|keep|coexist|dismiss>")
	}
	res, err := memgraph.ResolveInbox(args[0], args[1], nil)
	if err != nil {
		return err
	}
	fmt.Printf("resolved %s with action=%s\n", res.InboxID, res.Action)
	return nil
}

func memImportCmd(args []string) error {
	if len(args) == 0 {
		return errors.New("usage: moepie mem import <claude-mem|markdown> [path]")
	}
	p := ""
	if len(args) > 1 {
		p = args[1]
	}
	var rep memgraph.ImportReport
	var err error
	switch strings.ToLower(args[0]) {
	case "claude-mem":
		rep, err = memgraph.ImportClaudeMem(p)
	case "markdown":
		rep, err = memgraph.ImportMarkdownDir(p)
	default:
		return fmt.Errorf("unknown import source %q", args[0])
	}
	if err != nil {
		return err
	}
	fmt.Printf("imported=%d skipped=%d errors=%d from %s\n", rep.Imported, rep.Skipped, len(rep.Errors), rep.Source)
	return nil
}

func memStatusCmd(args []string) error {
	fs := flag.NewFlagSet("mem status", flag.ContinueOnError)
	asJSON := fs.Bool("json", false, "emit JSON")
	if err := parseFlexible(fs, args); err != nil {
		return err
	}
	sv, err := memgraph.Stats(7)
	if err != nil {
		return err
	}
	if *asJSON {
		return writeCLIJSON(sv)
	}
	fmt.Printf("memory store: %s\n", memgraph.MemoryDir())
	fmt.Printf("memories: %d active / %d superseded / %d archived (%d spaces, %d edges, %d inbox)\n",
		sv.TotalActive, sv.TotalSuperseded, sv.TotalArchived, len(sv.Spaces), sv.TotalEdges, sv.PendingInbox)
	return nil
}

// contextCmd provides terminal review and dry-run cleanup views.
func contextCmd(args []string) error {
	if len(args) == 0 || args[0] == "-h" || args[0] == "--help" || args[0] == "help" {
		fmt.Print(contextCLIUsage)
		return nil
	}
	sub, rest := args[0], args[1:]
	switch sub {
	case "review":
		fs := flag.NewFlagSet("context review", flag.ContinueOnError)
		days := fs.Int("days", 7, "days to review (1..30)")
		agentFilter := fs.String("agent", "", "filter by agent")
		markdown := fs.Bool("markdown", true, "emit Markdown (default)")
		asJSON := fs.Bool("json", false, "emit JSON")
		if err := parseFlexible(fs, rest); err != nil {
			return err
		}
		d := *days
		if d <= 0 {
			d = 7
		} else if d > 30 {
			d = 30
		}
		now := time.Now()
		since := now.Add(-time.Duration(d) * 24 * time.Hour)
		routes := cliReviewRoutes(now, d)
		libView, _ := library.Read(nil)
		instrView, _ := library.ReadInstructions()
		rep := contextops.BuildReview(contextops.ReviewInput{
			Days:           d,
			AgentFilter:    *agentFilter,
			Now:            now,
			Routes:         routes,
			Sessions:       sessions.List(400),
			Calls:          sessions.Calls(since),
			Library:        libView,
			Instructions:   instrView,
			DistilledCount: memgraph.DistilledCountsBySession(),
		})
		if *asJSON {
			return writeCLIJSON(rep)
		}
		if !*markdown {
			printReviewSummary(rep)
			return nil
		}
		fmt.Print(contextops.RenderReviewMarkdown(rep))
		return nil

	case "clean":
		fs := flag.NewFlagSet("context clean", flag.ContinueOnError)
		dryRun := fs.Bool("dry-run", true, "preview cleanup items without modifying files")
		asJSON := fs.Bool("json", false, "emit JSON")
		if err := parseFlexible(fs, rest); err != nil {
			return err
		}
		if !*dryRun {
			return errors.New("destructive CLI cleanup requires reviewing in GUI or using --dry-run")
		}
		cfg, _ := contextops.LoadConfig()
		libView, _ := library.Read(nil)
		instrView, _ := library.ReadInstructions()
		all, _ := memgraph.All()
		briefs := make([]contextops.MemoryBrief, 0, len(all))
		for _, m := range all {
			briefs = append(briefs, contextops.MemoryBrief{
				ID: m.ID, Title: m.Title, Body: m.Body, Space: m.Space,
				Kind: m.Kind, Tags: m.Tags, Importance: m.Importance,
				Status: m.Status, Fixed: m.Fixed, Uses: m.Uses, Skill: m.Skill,
				Updated: m.Updated,
			})
		}
		prev := contextops.PreviewClean(contextops.CleanInput{
			Now:          time.Now(),
			Config:       cfg,
			Sessions:     sessions.List(400),
			Memories:     briefs,
			Library:      libView,
			Instructions: instrView,
		})
		if *asJSON {
			return writeCLIJSON(prev)
		}
		fmt.Printf("Dry-run cleanup preview: %d item(s), %d security finding(s)\n", len(prev.Items), len(prev.Findings))
		for _, it := range prev.Items {
			fmt.Printf("  [%s/%s] %s — %s\n", it.AssetKind, it.Risk, it.Title, it.Reason)
		}
		return nil

	default:
		return fmt.Errorf("unknown context command %q (run `moepie context --help`)", sub)
	}
}

func cliReviewRoutes(now time.Time, days int) []gateway.Route {
	seen := map[int64]bool{}
	var out []gateway.Route
	for i := days - 1; i >= 0; i-- {
		day := now.AddDate(0, 0, -i).Format("2006-01-02")
		_, rs, _ := gateway.History(day)
		for _, x := range rs {
			if x.ID != 0 {
				if seen[x.ID] {
					continue
				}
				seen[x.ID] = true
			}
			out = append(out, x)
		}
	}
	return out
}

func printReviewSummary(rep contextops.ReviewReport) {
	scope := "all agents"
	if rep.Agent != "" {
		scope = "agent=" + rep.Agent
	}
	fmt.Printf("Context review (%dd, %s):\n", rep.Days, scope)
	fmt.Printf("  sessions=%d requests=%d cache=%.1f%% baseline=%.1f%% compacts=%d errors=%d anomalies=%d pending_distill=%d\n",
		rep.Summary.Sessions, rep.Summary.GatewayRequests,
		rep.Summary.CacheHitRate*100, rep.Summary.BaselineShare*100,
		rep.Summary.Compacts, rep.Summary.Errors,
		rep.Summary.AnomalyCount, rep.Summary.PendingDistill)
	for _, sig := range rep.Signals {
		fmt.Printf("  agent %s: score=%d reqs=%d sessions=%d p90=%d cache=%.1f%% err=%.1f%%\n",
			sig.Agent, sig.Score, sig.Requests, sig.Sessions, sig.WindowPeakP90,
			sig.CacheHitRate*100, sig.ErrorRate*100)
	}
	if len(rep.Anomalies) > 0 {
		fmt.Printf("  top anomalies (%d):\n", len(rep.Anomalies))
		for _, a := range rep.Anomalies[:min(5, len(rep.Anomalies))] {
			fmt.Printf("    [%s] %s (%s) peak=%d/%d reasons=%s\n",
				a.Agent, a.Title, a.SessionID, a.PeakTokens, a.Window, strings.Join(a.Reasons, ","))
		}
	}
}

type isBoolFlag interface {
	IsBoolFlag() bool
}

// parseFlexible lets flags appear before or after positional arguments so
// commands like `moepie mem search <query> --with-links --json` and
// `moepie mem evolve <id> --title ... --body ...` work as documented.
func parseFlexible(fs *flag.FlagSet, args []string) error {
	boolFlags := map[string]bool{}
	fs.VisitAll(func(f *flag.Flag) {
		if bf, ok := f.Value.(isBoolFlag); ok && bf.IsBoolFlag() {
			boolFlags[f.Name] = true
		}
	})
	var flags, pos []string
	for i := 0; i < len(args); i++ {
		a := args[i]
		if a == "--" {
			pos = append(pos, args[i+1:]...)
			break
		}
		if strings.HasPrefix(a, "-") && len(a) > 1 {
			flags = append(flags, a)
			name := strings.TrimPrefix(strings.TrimPrefix(a, "-"), "-")
			if !strings.Contains(name, "=") && fs.Lookup(name) != nil && !boolFlags[name] && i+1 < len(args) {
				i++
				flags = append(flags, args[i])
			}
			continue
		}
		pos = append(pos, a)
	}
	reordered := make([]string, 0, len(flags)+len(pos)+1)
	reordered = append(reordered, flags...)
	if len(pos) > 0 {
		reordered = append(reordered, "--")
		reordered = append(reordered, pos...)
	}
	return fs.Parse(reordered)
}

func writeCLIJSON(v any) error {
	enc := json.NewEncoder(os.Stdout)
	enc.SetIndent("", "  ")
	return enc.Encode(v)
}
