package gui

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"path/filepath"
	"strconv"
	"strings"
	"sync"
	"time"

	"github.com/yetone/magpie/internal/contextops"
	"github.com/yetone/magpie/internal/gateway"
	"github.com/yetone/magpie/internal/library"
	"github.com/yetone/magpie/internal/memgraph"
	"github.com/yetone/magpie/internal/provider"
	"github.com/yetone/magpie/internal/sessions"
)

func init() {
	distilledCountHook = memgraph.DistilledCountsBySession
}

// distilledCountHook lets the memory subsystem report per-session distilled
// memory counts to Review without creating circular dependencies.
var distilledCountHook func() map[string]int

const maxHubBodyBytes = 2 << 20 // 2 MiB

var (
	promoteInstrMu  sync.Mutex
	hubGatewayReady = func() bool { return served.Load() != nil }
)

func decodeHubJSON(rw http.ResponseWriter, r *http.Request, dst any, allowEmpty bool) bool {
	if r.Body == nil {
		if allowEmpty {
			return true
		}
		fail(rw, errors.New("request body is required"))
		return false
	}
	r.Body = http.MaxBytesReader(rw, r.Body, maxHubBodyBytes)
	dec := json.NewDecoder(r.Body)
	if err := dec.Decode(dst); err != nil {
		if allowEmpty && errors.Is(err, io.EOF) {
			return true
		}
		fail(rw, err)
		return false
	}
	var extra any
	if err := dec.Decode(&extra); err != nil {
		if errors.Is(err, io.EOF) {
			return true
		}
		fail(rw, err)
		return false
	}
	fail(rw, errors.New("unexpected trailing JSON data"))
	return false
}

func failForbidden(rw http.ResponseWriter, msg string) {
	rw.Header().Set("Content-Type", "application/json")
	rw.WriteHeader(http.StatusForbidden)
	_ = json.NewEncoder(rw).Encode(map[string]string{"error": msg})
}

func validateMemoryDir(raw string) (string, error) {
	raw = strings.TrimSpace(raw)
	if raw == "" {
		return "", nil
	}
	for _, part := range strings.FieldsFunc(raw, func(r rune) bool { return r == '/' || r == '\\' }) {
		if part == ".." {
			return "", errors.New("memory directory cannot contain '..' path traversal")
		}
	}
	clean := filepath.Clean(raw)
	if !filepath.IsAbs(clean) {
		return "", errors.New("memory directory must be an absolute path")
	}
	if filepath.Dir(clean) == clean {
		return "", errors.New("memory directory cannot be a filesystem root")
	}
	return clean, nil
}

type hubRouteDay struct {
	key    string
	routes []gateway.Route
}

var hubRouteCache = struct {
	sync.Mutex
	days map[string]hubRouteDay
}{days: map[string]hubRouteDay{}}

// slimHubRoute retains only the fields contextops.BuildReview inspects,
// dropping Tries/Order/Left/Group/Nested and heavy non-telemetry prompt items
// so multi-day reviews stay bounded in RAM.
func slimHubRoute(x gateway.Route) gateway.Route {
	s := gateway.Route{
		ID:            x.ID,
		Time:          x.Time,
		Agent:         x.Agent,
		Session:       x.Session,
		ParentSession: x.ParentSession,
		Conv:          x.Conv,
		Model:         x.Model,
		Status:        x.Status,
		Error:         x.Error,
		Done:          x.Done,
		Kind:          x.Kind,
		Sub:           x.Sub,
	}
	if n := len(x.Usage); n > 0 {
		s.Usage = []gateway.RouteUsage{x.Usage[n-1]}
	}
	if p := x.Prompt; p != nil {
		parts := make([]gateway.PromptPart, len(p.Parts))
		for i, pt := range p.Parts {
			cp := gateway.PromptPart{Kind: pt.Kind, Tokens: pt.Tokens}
			switch pt.Kind {
			case gateway.PartTools, gateway.PartResults, gateway.PartSkills, gateway.PartMemory:
				cp.Items = pt.Items
			}
			parts[i] = cp
		}
		s.Prompt = &gateway.Prompt{
			Tokens:  p.Tokens,
			Window:  p.Window,
			Turns:   p.Turns,
			Counted: p.Counted,
			Parts:   parts,
		}
	}
	return s
}

// hubRoutes gathers slimmed gateway routes (preserving Prompt.Parts telemetry)
// for the past N days from a per-day mtime/size cache, plus live finished routes
// from the running gateway.
func hubRoutes(r *http.Request, days int) []gateway.Route {
	if days <= 0 || days > 30 {
		days = 7
	}
	hubRouteCache.Lock()
	seen := map[int64]bool{}
	var out []gateway.Route
	now := time.Now()
	histDir := gateway.HistoryDir()
	asked := make(map[string]bool, days)
	for i := days - 1; i >= 0; i-- {
		day := now.AddDate(0, 0, -i).Format("2006-01-02")
		asked[day] = true
		st := histDir + "|" + dayStamp(day)
		d, ok := hubRouteCache.days[day]
		if !ok || d.key != st {
			_, rs, _ := gateway.History(day)
			slim := make([]gateway.Route, len(rs))
			for j, x := range rs {
				slim[j] = slimHubRoute(x)
			}
			d = hubRouteDay{key: st, routes: slim}
			hubRouteCache.days[day] = d
		}
		for _, x := range d.routes {
			if x.ID != 0 {
				if seen[x.ID] {
					continue
				}
				seen[x.ID] = true
			}
			out = append(out, x)
		}
	}
	for day := range hubRouteCache.days {
		if !asked[day] {
			delete(hubRouteCache.days, day)
		}
	}
	hubRouteCache.Unlock()

	if gw := served.Load(); gw != nil {
		for _, x := range gw.Trace(r.Context(), 0, 0).Routes {
			if !x.Done {
				continue
			}
			if x.ID != 0 {
				if seen[x.ID] {
					continue
				}
				seen[x.ID] = true
			}
			out = append(out, slimHubRoute(x))
		}
	}
	return out
}

func buildHubReview(r *http.Request, days int, agentFilter string) (contextops.ReviewReport, *library.View, *library.InstructionsView) {
	if days <= 0 || days > 30 {
		days = 7
	}
	now := time.Now()
	since := now.Add(-time.Duration(days) * 24 * time.Hour)

	routes := hubRoutes(r, days)
	sessList := sessions.List(400)
	calls := sessions.Calls(since)
	libView, _ := library.Read(nil)
	instrView, _ := library.ReadInstructions()

	var distilled map[string]int
	if distilledCountHook != nil {
		distilled = distilledCountHook()
	}

	report := contextops.BuildReview(contextops.ReviewInput{
		Days:           days,
		AgentFilter:    agentFilter,
		Now:            now,
		Routes:         routes,
		Sessions:       sessList,
		Calls:          calls,
		Library:        libView,
		Instructions:   instrView,
		DistilledCount: distilled,
	})
	return report, libView, instrView
}

type hubTuneResponse struct {
	Days       int                             `json:"days"`
	ToolTuneOn bool                            `json:"toolTuneOn"`
	Replay     tuneState                       `json:"replay"`
	Diet       []contextops.DietAdvice         `json:"diet"`
	Tools      []contextops.ToolRecommendation `json:"tools"`
	Undo       []contextops.UndoRecord         `json:"undo"`
}

func buildHubTuneWithReport(days int, cfg contextops.Config, report contextops.ReviewReport, libView *library.View, replay tuneState) hubTuneResponse {
	if libView == nil {
		libView, _ = library.Read(nil)
	}
	diet := contextops.BuildPromptDiet(report, libView)
	if diet == nil {
		diet = []contextops.DietAdvice{}
	}
	var toolRecs []contextops.ToolRecommendation
	if cfg.ToolTuneOn {
		toolRecs = contextops.BuildToolRecommendations(contextops.ToolTuneInput{
			Report:  report,
			Library: libView,
			CtxMode: library.ReadCtxMode(),
			RTK:     library.ReadRTK(),
		})
	}
	if toolRecs == nil {
		toolRecs = []contextops.ToolRecommendation{}
	}
	undoList, _ := contextops.ListUndo("tune")
	if undoList == nil {
		undoList = []contextops.UndoRecord{}
	}
	return hubTuneResponse{
		Days:       days,
		ToolTuneOn: cfg.ToolTuneOn,
		Replay:     replay,
		Diet:       diet,
		Tools:      toolRecs,
		Undo:       undoList,
	}
}

func buildHubTuneSnapshot(r *http.Request, days int) (hubTuneResponse, contextops.ReviewReport, contextops.Config) {
	if days <= 0 || days > 30 {
		days = 7
	}
	cfg, _ := contextops.LoadConfig()
	report, libView, _ := buildHubReview(r, days, "")
	replay := tuneFor(days)
	return buildHubTuneWithReport(days, cfg, report, libView, replay), report, cfg
}

func buildHubTune(r *http.Request, days int) hubTuneResponse {
	res, _, _ := buildHubTuneSnapshot(r, days)
	return res
}

func memoryBriefs() []contextops.MemoryBrief {
	all, err := memgraph.All()
	if err != nil {
		return nil
	}
	out := make([]contextops.MemoryBrief, 0, len(all))
	for _, m := range all {
		out = append(out, contextops.MemoryBrief{
			ID:         m.ID,
			Title:      m.Title,
			Body:       m.Body,
			Space:      m.Space,
			Kind:       m.Kind,
			Tags:       m.Tags,
			Importance: m.Importance,
			Status:     m.Status,
			Fixed:      m.Fixed,
			Uses:       m.Usage.Adopted,
			Skill:      m.Skill,
			Updated:    m.Updated,
		})
	}
	return out
}

func hubSideComplete(ctx context.Context, targetModelOrGroup, _effort, system, user string) (string, error) {
	model := strings.TrimSpace(targetModelOrGroup)
	if model == "" {
		m, err := draftModel()
		if err != nil || m == "" {
			return "", errors.New("no model configured or available for background distillation")
		}
		model = m
	}
	return draftAsk(ctx, model, system, user)
}

func collectDistillInputs(days int, sessionRef string) []memgraph.DistillSessionInput {
	if days == 0 {
		days = 7
	}
	now := time.Now()
	var cutoff time.Time
	if days > 0 {
		cutoff = now.Add(-time.Duration(days) * 24 * time.Hour)
	}
	list := sessions.List(400)
	marks := memgraph.CursorMarks()
	var candidates []sessions.Session
	if sessionRef != "" {
		for _, s := range list {
			if s.ParentSession != "" || s.Agent == "memory" {
				continue
			}
			if sessions.SessionRef(s) == sessionRef || s.ID == sessionRef {
				candidates = append(candidates, s)
				break
			}
		}
		if len(candidates) == 0 {
			if ag, id, ok := strings.Cut(sessionRef, ":"); ok && ag != "" && id != "" {
				if s, found := sessions.Find(ag, id); found && s.ParentSession == "" && s.Agent != "memory" {
					candidates = append(candidates, s)
				}
			}
		}
	} else {
		for _, s := range list {
			if s.ParentSession != "" || s.Agent == "memory" {
				continue
			}
			if !cutoff.IsZero() && !s.Last.IsZero() && s.Last.Before(cutoff) {
				continue
			}
			// Wait until session has been quiet for 30 minutes unless explicitly requested.
			if !s.Last.IsZero() && now.Sub(s.Last) < 30*time.Minute {
				continue
			}
			ref := sessions.SessionRef(s)
			if prev, ok := marks[ref]; ok && prev >= s.Last.Unix() {
				continue
			}
			candidates = append(candidates, s)
		}
	}

	var out []memgraph.DistillSessionInput
	for _, s := range candidates {
		ref := sessions.SessionRef(s)

		var tr sessions.Transcript
		var err error
		if s.Gateway {
			tr, err = sessions.GatewayTranscript(s.Agent, s.ID)
		} else if s.Transcript {
			tr, err = sessions.ReadTranscript(s, sessions.ReadAsk{MaxChars: 48_000})
		} else {
			continue
		}
		if err != nil || len(tr.Parts) == 0 {
			continue
		}
		var userBuf, convBuf strings.Builder
		userTurns := 0
		for _, p := range tr.Parts {
			if p.Kind != "text" || strings.TrimSpace(p.Text) == "" {
				continue
			}
			switch p.Role {
			case "user":
				userTurns++
				userBuf.WriteString(p.Text)
				userBuf.WriteByte('\n')
				convBuf.WriteString("User: ")
				convBuf.WriteString(p.Text)
				convBuf.WriteString("\n\n")
			case "assistant":
				convBuf.WriteString("Assistant: ")
				convBuf.WriteString(p.Text)
				convBuf.WriteString("\n\n")
			}
		}
		if userTurns < 2 && sessionRef == "" {
			continue
		}
		space := memgraph.GlobalSpace
		if strings.TrimSpace(s.Cwd) != "" {
			p, err := memgraph.ResolveRecallProject(s.Cwd)
			if err != nil {
				continue
			}
			space = p.Space
			if space == "" {
				space = memgraph.NormalizeSpace(filepath.Base(s.Cwd))
			}
		}
		out = append(out, memgraph.DistillSessionInput{
			SessionRef: ref,
			Space:      space,
			UserText:   userBuf.String(),
			Transcript: convBuf.String(),
			Modified:   s.Last,
		})
	}
	return out
}

func availableCuratorModels() []string {
	var out []string
	seen := map[string]bool{}
	for _, g := range provider.Groups() {
		id := "group/" + g.ID
		if !seen[id] {
			seen[id] = true
			out = append(out, id)
		}
	}
	for _, e := range provider.Catalog() {
		if e.ID != "" && !seen[e.ID] {
			seen[e.ID] = true
			out = append(out, e.ID)
		}
		if len(out) >= 40 {
			break
		}
	}
	return out
}

// realCleanExecutor bridges contextops.CleanExecutor to sessions, memgraph, and library.
type realCleanExecutor struct{}

func (realCleanExecutor) TrashSession(agentID, id string) (string, error) {
	tr, err := sessions.Delete(agentID, id)
	if err != nil {
		return "", err
	}
	return tr.Key, nil
}

func (realCleanExecutor) RestoreSession(trashKey string) error {
	_, err := sessions.Restore(trashKey)
	return err
}

func (realCleanExecutor) ArchiveMemory(id string) (string, error) {
	m, err := memgraph.Get(id)
	if err != nil {
		return "", err
	}
	if m.Fixed {
		return "", fmt.Errorf("memory %s is fixed and cannot be auto-archived", m.ID)
	}
	prev := m.Status
	if _, err := memgraph.SetStatus([]string{m.ID}, memgraph.StatusArchived, false); err != nil {
		return "", err
	}
	return prev, nil
}

func (realCleanExecutor) RestoreMemory(id, prevStatus string) error {
	m, err := memgraph.Get(id)
	if err != nil {
		if errors.Is(err, memgraph.ErrNotFound) {
			return nil
		}
		return err
	}
	if m.Fixed || m.Status != memgraph.StatusArchived {
		return nil
	}
	_, err = memgraph.SetStatus([]string{m.ID}, prevStatus, false)
	return err
}

func (realCleanExecutor) RemoveSkill(name string) error {
	_, err := library.RemoveSkill(name)
	return err
}

func (realCleanExecutor) GetSkillAgents(name string) ([]string, bool) {
	return contextops.LibraryToolApplier{}.GetSkillAgents(name)
}

func (realCleanExecutor) SetSkillAgents(name string, agents []string) error {
	return contextops.LibraryToolApplier{}.SetSkillAgents(name, agents)
}

func buildCleanPreview() contextops.CleanPreview {
	cfg, _ := contextops.LoadConfig()
	libView, _ := library.Read(nil)
	instrView, _ := library.ReadInstructions()
	return contextops.PreviewClean(contextops.CleanInput{
		Now:          time.Now(),
		Config:       cfg,
		Sessions:     sessions.List(400),
		Memories:     memoryBriefs(),
		Library:      libView,
		Instructions: instrView,
	})
}

func contextHubRoutes(mux *http.ServeMux, w Windows) {
	contextExperienceRoutes(mux, w)
	contextChangeRoutes(mux, w)
	contextRecallRoutes(mux, w)
	// ---- Config ----
	mux.HandleFunc("GET /api/context/hub/config", func(rw http.ResponseWriter, r *http.Request) {
		cfg, err := contextops.LoadConfig()
		if err != nil {
			fail(rw, err)
			return
		}
		writeJSON(rw, cfg)
	})

	mux.HandleFunc("POST /api/context/hub/config", func(rw http.ResponseWriter, r *http.Request) {
		var cfg contextops.Config
		if !decodeHubJSON(rw, r, &cfg, false) {
			return
		}
		oldCfg, _ := contextops.LoadConfig()
		newMemDir := strings.TrimSpace(cfg.MemoryDir)
		if newMemDir != strings.TrimSpace(oldCfg.MemoryDir) {
			if isWeb(w) {
				failForbidden(rw, "memory directory cannot be changed from the web UI")
				return
			}
			cleanDir, err := validateMemoryDir(newMemDir)
			if err != nil {
				fail(rw, err)
				return
			}
			cfg.MemoryDir = cleanDir
		} else {
			cfg.MemoryDir = strings.TrimSpace(oldCfg.MemoryDir)
		}
		if err := contextops.SaveConfig(cfg); err != nil {
			fail(rw, err)
			return
		}
		saved, _ := contextops.LoadConfig()
		writeJSON(rw, saved)
	})

	// ---- Review ----
	mux.HandleFunc("GET /api/context/review", func(rw http.ResponseWriter, r *http.Request) {
		days, _ := strconv.Atoi(r.URL.Query().Get("days"))
		agentFilter := strings.TrimSpace(r.URL.Query().Get("agent"))
		report, _, _ := buildHubReview(r, days, agentFilter)
		writeJSON(rw, report)
	})

	mux.HandleFunc("POST /api/context/review/export", func(rw http.ResponseWriter, r *http.Request) {
		var in struct {
			Days  int    `json:"days"`
			Agent string `json:"agent"`
		}
		if !decodeHubJSON(rw, r, &in, true) {
			return
		}
		report, _, _ := buildHubReview(r, in.Days, in.Agent)
		writeJSON(rw, map[string]any{
			"markdown": contextops.RenderReviewMarkdown(report),
			"days":     report.Days,
		})
	})

	// ---- Memory & Knowledge Graph ----
	mux.HandleFunc("GET /api/memory", func(rw http.ResponseWriter, r *http.Request) {
		q := r.URL.Query()
		offset, _ := strconv.Atoi(q.Get("offset"))
		limit, _ := strconv.Atoi(q.Get("limit"))
		if limit <= 0 {
			limit = 100
		}
		var tags []string
		if raw := strings.TrimSpace(q.Get("tags")); raw != "" {
			tags = strings.Split(raw, ",")
		}
		res, err := memgraph.Search(memgraph.SearchQuery{
			Text:      q.Get("q"),
			Space:     q.Get("space"),
			Kind:      q.Get("kind"),
			Status:    q.Get("status"),
			Tags:      tags,
			Offset:    offset,
			Limit:     limit,
			WithLinks: q.Get("withLinks") != "0",
		})
		if err != nil {
			fail(rw, err)
			return
		}
		writeJSON(rw, res)
	})

	mux.HandleFunc("GET /api/memory/graph", func(rw http.ResponseWriter, r *http.Request) {
		q := r.URL.Query()
		depth, _ := strconv.Atoi(q.Get("depth"))
		gr, err := memgraph.TraverseGraph(strings.TrimSpace(q.Get("id")), strings.TrimSpace(q.Get("space")), depth)
		if err != nil {
			fail(rw, err)
			return
		}
		writeJSON(rw, gr)
	})

	mux.HandleFunc("GET /api/memory/stats", func(rw http.ResponseWriter, r *http.Request) {
		days, _ := strconv.Atoi(r.URL.Query().Get("days"))
		sv, err := memgraph.Stats(days)
		if err != nil {
			fail(rw, err)
			return
		}
		writeJSON(rw, sv)
	})

	mux.HandleFunc("POST /api/memory", func(rw http.ResponseWriter, r *http.Request) {
		var in memgraph.SaveInput
		if !decodeHubJSON(rw, r, &in, false) {
			return
		}
		if isWeb(w) && (in.Evidence != nil || in.Shared != nil && *in.Shared) {
			failForbidden(rw, "sharing or saving review evidence requires the desktop app")
			return
		}
		if err := checkReviewMemory(&in); err != nil {
			fail(rw, err)
			return
		}
		in.ByUser = true
		m, added, err := memgraph.Save(in)
		if err != nil {
			fail(rw, err)
			return
		}
		writeJSON(rw, map[string]any{"memory": m, "added": added})
	})

	mux.HandleFunc("POST /api/memory/evolve", func(rw http.ResponseWriter, r *http.Request) {
		var in struct {
			OldID string             `json:"oldId"`
			Note  string             `json:"note"`
			Next  memgraph.SaveInput `json:"next"`
		}
		if !decodeHubJSON(rw, r, &in, false) {
			return
		}
		if isWeb(w) && (in.Next.Evidence != nil || in.Next.Shared != nil && *in.Next.Shared) {
			failForbidden(rw, "sharing or saving review evidence requires the desktop app")
			return
		}
		if err := checkReviewMemory(&in.Next); err != nil {
			fail(rw, err)
			return
		}
		in.Next.ByUser = true
		created, old, err := memgraph.Evolve(in.OldID, in.Next, in.Note)
		if err != nil {
			fail(rw, err)
			return
		}
		writeJSON(rw, map[string]any{"created": created, "superseded": old})
	})

	mux.HandleFunc("POST /api/memory/link", func(rw http.ResponseWriter, r *http.Request) {
		var in struct {
			SrcID string `json:"srcId"`
			DstID string `json:"dstId"`
			Rel   string `json:"rel"`
			Note  string `json:"note"`
		}
		if !decodeHubJSON(rw, r, &in, false) {
			return
		}
		m, err := memgraph.AddLink(in.SrcID, in.DstID, in.Rel, in.Note)
		if err != nil {
			fail(rw, err)
			return
		}
		writeJSON(rw, map[string]any{"memory": m})
	})

	mux.HandleFunc("POST /api/memory/status", func(rw http.ResponseWriter, r *http.Request) {
		var in struct {
			IDs    []string `json:"ids"`
			Status string   `json:"status"`
		}
		if !decodeHubJSON(rw, r, &in, false) {
			return
		}
		n, err := memgraph.SetStatus(in.IDs, in.Status, true)
		if err != nil {
			fail(rw, err)
			return
		}
		writeJSON(rw, map[string]any{"changed": n})
	})

	mux.HandleFunc("POST /api/memory/remove", func(rw http.ResponseWriter, r *http.Request) {
		var in struct {
			IDs []string `json:"ids"`
		}
		if !decodeHubJSON(rw, r, &in, false) {
			return
		}
		n, err := memgraph.Remove(in.IDs, true)
		if err != nil {
			fail(rw, err)
			return
		}
		writeJSON(rw, map[string]any{"removed": n})
	})

	mux.HandleFunc("POST /api/memory/reindex", func(rw http.ResponseWriter, r *http.Request) {
		st, err := memgraph.Reindex()
		if err != nil {
			fail(rw, err)
			return
		}
		writeJSON(rw, st)
	})

	mux.HandleFunc("GET /api/memory/inbox", func(rw http.ResponseWriter, r *http.Request) {
		items, err := memgraph.ListInbox()
		if err != nil {
			fail(rw, err)
			return
		}
		writeJSON(rw, map[string]any{"items": items})
	})

	mux.HandleFunc("POST /api/memory/inbox/resolve", func(rw http.ResponseWriter, r *http.Request) {
		var in struct {
			ID     string              `json:"id"`
			Action string              `json:"action"`
			Edited *memgraph.SaveInput `json:"edited,omitempty"`
		}
		if !decodeHubJSON(rw, r, &in, false) {
			return
		}
		res, err := memgraph.ResolveInbox(in.ID, in.Action, in.Edited)
		if err != nil {
			fail(rw, err)
			return
		}
		writeJSON(rw, res)
	})

	mux.HandleFunc("POST /api/memory/import", func(rw http.ResponseWriter, r *http.Request) {
		var in struct {
			Kind string `json:"kind"` // claude-mem | markdown
			Path string `json:"path"`
		}
		if !decodeHubJSON(rw, r, &in, false) {
			return
		}
		in.Path = strings.TrimSpace(in.Path)
		if isWeb(w) && in.Path != "" {
			failForbidden(rw, "importing from a custom host path is not allowed from the web UI")
			return
		}
		var rep memgraph.ImportReport
		var err error
		switch strings.ToLower(strings.TrimSpace(in.Kind)) {
		case "claude-mem":
			rep, err = memgraph.ImportClaudeMem(in.Path)
		case "markdown":
			rep, err = memgraph.ImportMarkdownDir(in.Path)
		default:
			fail(rw, fmt.Errorf("unsupported import kind %q", in.Kind))
			return
		}
		if err != nil {
			fail(rw, err)
			return
		}
		writeJSON(rw, rep)
	})

	// ---- Organize (Distill, Dreaming, Cross-Asset Promotions) ----
	mux.HandleFunc("GET /api/context/organize", func(rw http.ResponseWriter, r *http.Request) {
		cfg, _ := contextops.LoadConfig()
		prog := memgraph.GetDistillProgress()
		promos := contextops.BuildPromotions(memoryBriefs(), nil)
		if promos == nil {
			promos = []contextops.PromotionSuggestion{}
		}
		undos, _ := contextops.ListUndo("organize")
		if undos == nil {
			undos = []contextops.UndoRecord{}
		}
		autoModel, _ := draftModel()
		writeJSON(rw, map[string]any{
			"config":     cfg,
			"distill":    prog,
			"dreaming":   memgraph.Dreaming(),
			"promotions": promos,
			"undo":       undos,
			"autoModel":  autoModel,
			"models":     availableCuratorModels(),
		})
	})

	mux.HandleFunc("POST /api/context/organize/distill", func(rw http.ResponseWriter, r *http.Request) {
		var in struct {
			Days       int    `json:"days"`
			Model      string `json:"model"`
			SessionRef string `json:"sessionRef"`
		}
		if !decodeHubJSON(rw, r, &in, true) {
			return
		}
		if memgraph.Distilling() {
			writeJSON(rw, map[string]any{"started": false, "queued": 0, "running": true, "distill": memgraph.GetDistillProgress()})
			return
		}
		if !hubGatewayReady() {
			fail(rw, errors.New("local gateway is not running in this process; start the gateway before running distillation"))
			return
		}
		cfg, _ := contextops.LoadConfig()
		days := in.Days
		if days == 0 {
			days = cfg.DistillDays
		}
		model := strings.TrimSpace(in.Model)
		if model == "" {
			model = cfg.DistillModel
		}
		inputs := collectDistillInputs(days, strings.TrimSpace(in.SessionRef))
		if len(inputs) == 0 {
			writeJSON(rw, map[string]any{"started": false, "queued": 0, "distill": memgraph.GetDistillProgress()})
			return
		}
		parentCtx := backendCtx
		if parentCtx == nil {
			parentCtx = context.Background()
		}
		started, queued := memgraph.StartDistillBatch(parentCtx, inputs, model, cfg.DistillEffort, hubSideComplete, contextops.DefaultPrivacyGate{})
		if !started {
			writeJSON(rw, map[string]any{"started": false, "queued": 0, "running": memgraph.Distilling(), "distill": memgraph.GetDistillProgress()})
			return
		}
		writeJSON(rw, map[string]any{"started": true, "queued": queued, "distill": memgraph.GetDistillProgress()})
	})

	mux.HandleFunc("POST /api/context/organize/distill/stop", func(rw http.ResponseWriter, r *http.Request) {
		memgraph.StopDistill()
		writeJSON(rw, map[string]any{"stopped": true, "distill": memgraph.GetDistillProgress()})
	})

	mux.HandleFunc("POST /api/context/organize/dream", func(rw http.ResponseWriter, r *http.Request) {
		var in struct {
			UseModel bool   `json:"useModel"`
			Model    string `json:"model"`
		}
		if !decodeHubJSON(rw, r, &in, true) {
			return
		}
		cfg, _ := contextops.LoadConfig()
		var comp contextops.SideJobComplete
		model := strings.TrimSpace(in.Model)
		if model == "" {
			model = cfg.DistillModel
		}
		if in.UseModel {
			if !hubGatewayReady() {
				fail(rw, errors.New("local gateway is not running in this process; start the gateway before running model-assisted dream tidying"))
				return
			}
			comp = hubSideComplete
		}
		res, err := memgraph.RunDream(r.Context(), model, cfg.DistillEffort, comp, contextops.DefaultPrivacyGate{}, cfg.CleanMemoryDays)
		if err != nil {
			fail(rw, err)
			return
		}
		writeJSON(rw, res)
	})

	mux.HandleFunc("POST /api/context/organize/dream/undo", func(rw http.ResponseWriter, r *http.Request) {
		var in struct {
			ID string `json:"id"`
		}
		if !decodeHubJSON(rw, r, &in, true) {
			return
		}
		rec, err := memgraph.UndoDream(in.ID)
		if err != nil {
			fail(rw, err)
			return
		}
		writeJSON(rw, rec)
	})

	mux.HandleFunc("POST /api/context/organize/promote", func(rw http.ResponseWriter, r *http.Request) {
		var in struct {
			Kind      string   `json:"kind"` // to_global | to_instruction | to_skill
			MemoryIDs []string `json:"memoryIds"`
			SkillName string   `json:"skillName"`
			Agents    []string `json:"agents"`
		}
		if !decodeHubJSON(rw, r, &in, false) {
			return
		}
		if len(in.MemoryIDs) == 0 {
			fail(rw, errors.New("memoryIds is required"))
			return
		}
		primary, err := memgraph.Get(in.MemoryIDs[0])
		if err != nil {
			fail(rw, err)
			return
		}
		switch in.Kind {
		case "to_global":
			m, _, err := memgraph.Save(memgraph.SaveInput{
				Title:      primary.Title,
				Body:       primary.Body,
				Space:      memgraph.GlobalSpace,
				Kind:       primary.Kind,
				Tags:       primary.Tags,
				Importance: max(primary.Importance, 0.8),
				ByUser:     true,
			})
			if err != nil {
				fail(rw, err)
				return
			}
			for _, id := range in.MemoryIDs {
				if _, err := memgraph.AddLink(m.ID, id, memgraph.RelSupersedes, "promoted to global"); err != nil {
					fail(rw, err)
					return
				}
			}
			if _, err := memgraph.SetStatus(in.MemoryIDs, memgraph.StatusSuperseded, false); err != nil {
				fail(rw, err)
				return
			}
			writeJSON(rw, map[string]any{"promoted": m})

		case "to_instruction":
			promoteInstrMu.Lock()
			defer promoteInstrMu.Unlock()
			iv, err := library.ReadInstructions()
			if err != nil {
				fail(rw, err)
				return
			}
			bullet := fmt.Sprintf("- **%s**: %s", strings.TrimSpace(primary.Title), strings.TrimSpace(primary.Body))
			normShared := strings.ReplaceAll(iv.Shared, "\r\n", "\n")
			normBullet := strings.ReplaceAll(bullet, "\r\n", "\n")
			if strings.Contains(normShared, normBullet) {
				writeJSON(rw, map[string]any{
					"duplicate": true,
					"result":    &library.Result{Changed: []string{}, Problems: []library.Problem{}},
				})
				return
			}
			base := strings.TrimRight(iv.Shared, "\r\n")
			updated := bullet + "\n"
			if base != "" {
				updated = base + "\n\n" + bullet + "\n"
			}
			res, err := library.SaveInstructions(library.InstructionsChange{Shared: &updated})
			if err != nil {
				fail(rw, err)
				return
			}
			writeJSON(rw, map[string]any{"result": res})

		case "to_skill":
			slug := strings.TrimSpace(in.SkillName)
			if slug == "" {
				slug = "mem-" + primary.ID[:min(8, len(primary.ID))]
			}
			md := contextops.RenderSkillDraft(slug, primary.Title, primary.Body)
			res, err := library.CreateSkill(slug, md, in.Agents)
			if err != nil {
				fail(rw, err)
				return
			}
			// Mark original procedure memory with created skill name and archive it.
			if _, _, err := memgraph.Save(memgraph.SaveInput{
				ID:     primary.ID,
				Title:  primary.Title,
				Body:   primary.Body,
				Skill:  slug,
				Status: memgraph.StatusArchived,
				ByUser: true,
			}); err != nil {
				fail(rw, err)
				return
			}
			writeJSON(rw, map[string]any{"skill": slug, "result": res})

		default:
			fail(rw, fmt.Errorf("unsupported promotion kind %q", in.Kind))
		}
	})

	// ---- Tune (Replay + Prompt Diet + Optional Harness Tools) ----
	mux.HandleFunc("GET /api/context/tune", func(rw http.ResponseWriter, r *http.Request) {
		days, _ := strconv.Atoi(r.URL.Query().Get("days"))
		writeJSON(rw, buildHubTune(r, days))
	})

	mux.HandleFunc("POST /api/context/tune/apply", func(rw http.ResponseWriter, r *http.Request) {
		var in struct {
			Days int      `json:"days"`
			IDs  []string `json:"ids"`
		}
		if !decodeHubJSON(rw, r, &in, false) {
			return
		}
		cur, report, cfg := buildHubTuneSnapshot(r, in.Days)
		rec, err := contextops.ApplyToolRecommendations(in.IDs, cur.Tools, contextops.LibraryToolApplier{})
		if err != nil {
			fail(rw, err)
			return
		}
		next := buildHubTuneWithReport(cur.Days, cfg, report, nil, cur.Replay)
		writeJSON(rw, map[string]any{
			"applied": rec,
			"tune":    next,
		})
	})

	mux.HandleFunc("POST /api/context/tune/undo", func(rw http.ResponseWriter, r *http.Request) {
		var in struct {
			ID   string `json:"id"`
			Days int    `json:"days"`
		}
		if !decodeHubJSON(rw, r, &in, true) {
			return
		}
		rec, err := contextops.UndoToolAdjustment(in.ID, contextops.LibraryToolApplier{})
		if err != nil {
			fail(rw, err)
			return
		}
		next := buildHubTune(r, in.Days)
		writeJSON(rw, map[string]any{
			"undone": rec,
			"tune":   next,
		})
	})

	// ---- Clean (Dry-run Preview + Reversible Apply & Undo) ----
	mux.HandleFunc("GET /api/context/clean/preview", func(rw http.ResponseWriter, r *http.Request) {
		prev := buildCleanPreview()
		undos, _ := contextops.ListUndo("clean")
		if undos == nil {
			undos = []contextops.UndoRecord{}
		}
		writeJSON(rw, map[string]any{
			"preview": prev,
			"undo":    undos,
		})
	})

	mux.HandleFunc("POST /api/context/clean/apply", func(rw http.ResponseWriter, r *http.Request) {
		var in struct {
			IDs []string `json:"ids"`
		}
		if !decodeHubJSON(rw, r, &in, false) {
			return
		}
		prev := buildCleanPreview()
		rec, err := contextops.ApplyClean(in.IDs, prev.Items, realCleanExecutor{})
		if err != nil {
			fail(rw, err)
			return
		}
		next := buildCleanPreview()
		undos, _ := contextops.ListUndo("clean")
		if undos == nil {
			undos = []contextops.UndoRecord{}
		}
		writeJSON(rw, map[string]any{
			"applied": rec,
			"preview": next,
			"undo":    undos,
		})
	})

	mux.HandleFunc("POST /api/context/clean/undo", func(rw http.ResponseWriter, r *http.Request) {
		var in struct {
			ID string `json:"id"`
		}
		if !decodeHubJSON(rw, r, &in, true) {
			return
		}
		rec, err := contextops.UndoClean(in.ID, realCleanExecutor{})
		if err != nil {
			fail(rw, err)
			return
		}
		next := buildCleanPreview()
		undos, _ := contextops.ListUndo("clean")
		if undos == nil {
			undos = []contextops.UndoRecord{}
		}
		writeJSON(rw, map[string]any{
			"undone":  rec,
			"preview": next,
			"undo":    undos,
		})
	})
}
