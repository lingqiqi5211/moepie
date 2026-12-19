package gui

import (
	"context"
	"errors"
	"fmt"
	"net/http"
	"os"
	"slices"
	"strconv"
	"strings"
	"sync"
	"time"

	"github.com/yetone/magpie/internal/contextops"
	"github.com/yetone/magpie/internal/gateway"
	"github.com/yetone/magpie/internal/memgraph"
	"github.com/yetone/magpie/internal/pluginrt"
	"github.com/yetone/magpie/internal/sessions"
)

var reviewLock sync.Mutex

func reviewWhenIdle(ctx context.Context) {
	timer := time.NewTimer(time.Minute)
	defer timer.Stop()
	for {
		select {
		case <-ctx.Done():
			return
		case <-timer.C:
			timer.Reset(15 * time.Minute)
			rt := pluginrt.Running()
			if rt == nil {
				continue
			}
			for _, s := range rt.Statuses() {
				if s.ID == "context" && s.State == pluginrt.Active {
					book, err := contextops.ReadReviewBook()
					if err == nil && book.Plan {
						_, _ = runReview(ctx, book.Project, "", true, time.Now())
					}
					break
				}
			}
		}
	}
}

func reviewTranscript(s sessions.Session, from int) (sessions.Transcript, error) {
	if !sessions.Reads(s.Agent) {
		return sessions.Transcript{}, sessions.ErrNotRead
	}
	if !s.Gateway {
		return sessions.ReadTranscript(s, sessions.ReadAsk{From: from, FromSet: true, MaxChars: 96000})
	}
	tr, err := sessions.GatewayTranscript(s.Agent, s.ID)
	if err != nil {
		return tr, err
	}
	if from < tr.From || from-tr.From > len(tr.Parts) {
		return tr, errors.New("gateway evidence expired")
	}
	tr.Parts = tr.Parts[from-tr.From:]
	tr.From = from
	return tr, nil
}

func registeredProject(projects []memgraph.RecallProject, dir string) bool {
	return dir == "" || slices.ContainsFunc(projects, func(p memgraph.RecallProject) bool { return p.Dir == dir })
}

// An automatic pass and a manual pass share checkpoints. Each source is
// committed separately, so cancellation or a bad file cannot lose its peers.
func runReview(ctx context.Context, project, ref string, automatic bool, now time.Time) (contextops.ReviewRun, error) {
	run := contextops.ReviewRun{At: now.Unix(), Project: project, Automatic: automatic, Errors: map[string]string{}}
	if !reviewLock.TryLock() {
		return run, errors.New("review already running")
	}
	defer reviewLock.Unlock()
	book, err := contextops.ReadReviewBook()
	if err != nil {
		return run, err
	}
	projects, err := memgraph.RecallProjects()
	if err != nil {
		return run, err
	}
	if !registeredProject(projects, project) {
		return run, errors.New("review project unavailable")
	}
	list := sessions.List(contextops.MaxReviewSources)
	// Give unfinished sources priority. A persistent read failure should not
	// starve new sources on every subsequent tick.
	previous := map[string]string{}
	if n := len(book.Runs); n > 0 {
		previous = book.Runs[n-1].Errors
	}
	rank := func(s sessions.Session) int {
		key := sessions.SessionRef(s)
		if previous[key] != "" {
			return 2
		}
		if c := book.Cursors[key]; c.Next > 0 && !c.Done {
			return 0
		}
		return 1
	}
	slices.SortStableFunc(list, func(x, y sessions.Session) int { return rank(x) - rank(y) })
	found := false
	for _, s := range list {
		if err := ctx.Err(); err != nil {
			return run, err
		}
		key := sessions.SessionRef(s)
		if ref != "" && ref != key || s.ParentSession != "" || s.Agent == "memory" || !sessions.Reads(s.Agent) {
			continue
		}
		root := memgraph.ProjectAt(projects, s.Cwd).Dir
		if project != "" && root != project {
			continue
		}
		found = true
		if !s.Transcript && !s.Gateway || s.Last.IsZero() {
			run.Skipped++
			continue
		}
		if now.Sub(s.Last) < 30*time.Minute {
			run.Active++
			continue
		}
		before := book.Cursors[key]
		if before.Done && before.Modified == s.Last.UnixNano() {
			continue
		}
		if run.Processed+run.Failed >= contextops.MaxReviewBatch {
			run.Pending++
			continue
		}
		tr, err := reviewTranscript(s, max(0, before.Next-1))
		if err == nil {
			err = contextops.UpdateReviewBook(func(b *contextops.ReviewBook) error {
				if automatic && (!b.Plan || b.Project != project) {
					return errors.New("review plan changed")
				}
				if err := b.Ingest(s, root, tr, before, now); err != nil {
					return err
				}
				if !b.Cursors[key].Done {
					run.Pending++
				}
				return nil
			})
		}
		if err != nil {
			run.Failed++
			run.Errors[key] = err.Error()
			continue
		}
		run.Processed++
	}
	if ref != "" && !found {
		return run, errors.New("session unavailable in the current scope")
	}
	return run, contextops.UpdateReviewBook(func(b *contextops.ReviewBook) error {
		if ref != "" {
			b.Runs = append(b.Runs, run)
			b.Runs = b.Runs[max(0, len(b.Runs)-50):]
		} else {
			b.Finish(run, project)
		}
		return nil
	})
}

func allowedTask(t *contextops.ReviewTask) bool {
	if t == nil {
		return false
	}
	for _, g := range t.Goals {
		agent, _, ok := strings.Cut(g.Ref, ":")
		if !ok || !sessions.Reads(agent) {
			return false
		}
	}
	return true
}

// Check consent and availability both when displaying a trial and again
// before publishing it. The session listing can briefly outlive its files.
func trialSources(projects []memgraph.RecallProject) contextops.TrialSources {
	live := contextops.TrialSources{}
	for _, s := range sessions.List(contextops.MaxReviewSources) {
		if s.ParentSession != "" || s.Agent == "memory" || !sessions.Reads(s.Agent) || (!s.Transcript && !s.Gateway) {
			continue
		}
		if !s.Gateway && s.Path != "" {
			if _, err := os.Stat(s.Path); err != nil {
				continue
			}
		}
		live[sessions.SessionRef(s)] = contextops.TrialSource{Project: memgraph.ProjectAt(projects, s.Cwd).Dir, Modified: s.Last.UnixNano()}
	}
	return live
}

func changeSource(t *contextops.ReviewTask) contextops.ChangeTask {
	agent, _, _ := strings.Cut(t.Goals[0].Ref, ":")
	return contextops.ChangeTask{TaskID: t.ID, Agent: agent, Project: t.Project, Kind: t.Kind, Model: t.Goals[0].Model, EndedAt: t.EndedAt}
}

// Resolve only the requested turn. Never substitute a different message at
// an old transcript offset after retention or editing.
func reviewEvidence(g contextops.Goal, project string) (map[string]string, error) {
	agent, id, _ := strings.Cut(g.Ref, ":")
	if !sessions.Reads(agent) {
		return nil, sessions.ErrNotRead
	}
	s, ok := sessions.Find(agent, id)
	if !ok {
		return nil, errors.New("source no longer available")
	}
	p, err := memgraph.ResolveRecallProject(s.Cwd)
	if err != nil || p.Dir != project {
		return nil, errors.New("source project changed")
	}
	read := func(pt contextops.ReviewPoint) (string, error) {
		tr, err := reviewTranscript(s, pt.Index)
		if err != nil {
			return "", err
		}
		if tr.From != pt.Index || len(tr.Parts) == 0 || contextops.PointFor(pt.Index, tr.Parts[0]) != pt {
			return "", errors.New("source changed, check original session")
		}
		text := []rune(tr.Parts[0].Text)
		if len(text) > 4000 {
			return string(text[:4000]) + "…", nil
		}
		return string(text), nil
	}
	ask, err := read(g.Ask)
	if err != nil {
		return nil, err
	}
	var reply string
	if g.Reply != nil {
		reply, err = read(*g.Reply)
		if err != nil {
			return nil, err
		}
	}
	return map[string]string{"ask": ask, "reply": reply, "key": sessions.SessionRef(s)}, nil
}

// A draft may stay open while its project, transcript or task changes. Resolve
// the turn again at commit time and persist its reference without a copied quote.
func checkReviewMemory(in *memgraph.SaveInput) error {
	e := in.Evidence
	if e == nil {
		return nil
	}
	b, err := contextops.ReadReviewBook()
	if err != nil {
		return err
	}
	t := b.Tasks[e.TaskID]
	if !allowedTask(t) || t.Project == "" || in.ID != "" {
		return errors.New("open a registered project task to save evidence")
	}
	p, err := memgraph.ResolveRecallProject(t.Project)
	if err != nil || p.Dir != t.Project || p.Space == "" || in.Space != p.Space {
		return errors.New("memory and evidence must belong to the same project")
	}
	for _, g := range t.Goals {
		if g.Ref == e.SessionKey && strconv.Itoa(g.Ask.Index) == e.MessageID {
			if _, err := reviewEvidence(g, t.Project); err != nil {
				return err
			}
			e.Quote, e.RequestID = "", ""
			return nil
		}
	}
	return errors.New("evidence changed, reopen the review")
}

// Resolve a flag against the same live trace or history used by the window.
// Route IDs are sequence numbers. Only the gateway can supply the time.
func reviewRequestTime(ctx context.Context, agent, session, day string, id int64) (time.Time, error) {
	if id <= 0 || agent == "" || !sessions.Reads(agent) || session == "" || len(session) > 512 {
		return time.Time{}, errors.New("select a request with a readable session")
	}
	var route gateway.Route
	if gw := served.Load(); gw != nil {
		for _, r := range gw.Trace(ctx, 0, 0).Routes {
			if r.ID == id {
				route = r
				break
			}
		}
	}
	if route.ID == 0 {
		date, err := time.Parse("2006-01-02", day)
		if err != nil {
			return time.Time{}, errors.New("invalid request date")
		}
		route, _ = gateway.HistoryRoute(id, date)
	}
	if route.ID != id || route.Agent != agent || route.Prompt == nil {
		return time.Time{}, errors.New("request no longer available")
	}
	recs := []ctxRec{recOf(route, false)}
	joinConvs(recs, func() []sessions.Session { return sessions.List(contextops.MaxReviewSources) })
	if sessionOfRec(&recs[0]) != session {
		return time.Time{}, errors.New("request does not belong to this session")
	}
	return route.Time, nil
}

func contextExperienceRoutes(mux *http.ServeMux, w Windows) {
	mux.HandleFunc("GET /api/context/experience", func(rw http.ResponseWriter, r *http.Request) {
		b, err := contextops.ReadReviewBook()
		if err != nil {
			fail(rw, err)
			return
		}
		q := r.URL.Query()
		project, agent := q.Get("project"), q.Get("agent")
		days, _ := strconv.Atoi(q.Get("days"))
		if days != 1 && days != 30 {
			days = 7
		}
		projects, err := memgraph.RecallProjects()
		if err != nil {
			fail(rw, err)
			return
		}
		for id, t := range b.Tasks {
			if !allowedTask(t) {
				delete(b.Tasks, id)
			}
		}
		if id := q.Get("taskID"); id != "" {
			t := b.ResolveTask(id)
			if t == nil {
				fail(rw, errors.New("task unavailable"))
				return
			}
			if raw := q.Get("turn"); raw != "" {
				i, err := strconv.Atoi(raw)
				if err != nil || i < 0 || i >= len(t.Goals) {
					fail(rw, errors.New("invalid turn"))
					return
				}
				data, err := reviewEvidence(t.Goals[i], t.Project)
				if err != nil {
					fail(rw, err)
					return
				}
				writeJSON(rw, data)
				return
			}
			live := trialSources(projects)
			writeJSON(rw, map[string]any{"task": t, "change": changeSource(t), "trial": b.Trial(t, live), "samples": b.SampleCandidates(t, live), "pendingRequests": b.PendingRequests(t), "current": b.Current(t), "fields": map[string]string{"experience": t.Field("experience"), "outcome": t.Field("outcome"), "acceptance": t.Field("acceptance")}})
			return
		}
		since := time.Now().AddDate(0, 0, -days)
		snap, tasks := b.Summary(project, agent, since)
		filter := q.Get("filter")
		if filter != "" {
			tasks = slices.DeleteFunc(tasks, func(t *contextops.ReviewTask) bool {
				switch filter {
				case "miss":
					return t.Field("experience") != "miss"
				case "rated":
					return t.Field("experience") == ""
				case "failed":
					return t.Field("acceptance") != "failed"
				case "corrections":
					return t.Corrections() == 0
				case "takeover":
					return t.Field("outcome") != "takeover"
				default:
					return b.Current(t).State != filter
				}
			})
		}
		flagRefs := map[string]int{}
		for _, req := range b.Flags {
			flagRefs[req.Ref]++
		}
		var rows []map[string]any
		for _, t := range tasks[:min(200, len(tasks))] {
			pending := 0
			seen := map[string]bool{}
			for _, g := range t.Goals {
				if !seen[g.Ref] {
					pending += flagRefs[g.Ref]
					seen[g.Ref] = true
				}
			}
			rows = append(rows, map[string]any{"task": changeSource(t), "ref": t.Goals[0].Ref, "turns": len(t.Goals), "pendingRequests": pending, "corrections": t.Corrections(), "revision": t.Revision, "current": b.Current(t), "experience": t.Field("experience"), "outcome": t.Field("outcome")})
		}
		flags := 0
		var sources []map[string]any
		for _, s := range sessions.List(contextops.MaxReviewSources) {
			if s.ParentSession != "" || s.Agent == "memory" || !sessions.Reads(s.Agent) || agent != "" && s.Agent != agent || (!s.Gateway && !s.Transcript) {
				continue
			}
			if project != "" && memgraph.ProjectAt(projects, s.Cwd).Dir != project {
				continue
			}
			ref := sessions.SessionRef(s)
			c := b.Cursors[ref]
			flags += flagRefs[ref]
			sources = append(sources, map[string]any{"ref": ref, "flags": flagRefs[ref], "title": s.Title, "active": time.Since(s.Last) < 30*time.Minute, "done": c.Done && c.Modified == s.Last.UnixNano()})
		}
		var runs []contextops.ReviewRun
		for i := len(b.Runs) - 1; i >= 0 && len(runs) < 5; i-- {
			run := b.Runs[i]
			if run.Project == project {
				runs = append(runs, run)
			}
		}
		reports := []map[string]any{}
		for _, s := range b.Reports {
			if s.Project != project || agent != "" {
				continue
			}
			changed := 0
			for id, v := range s.Revisions {
				if b.Tasks[id] == nil || b.Tasks[id].Revision != v {
					changed++
				}
			}
			reports = append(reports, map[string]any{"at": s.At, "counts": s.Counts, "changed": changed})
		}
		writeJSON(rw, map[string]any{"counts": snap.Counts, "matches": len(tasks), "tasks": rows, "runs": runs, "reports": reports, "sources": sources, "projects": projects, "plan": b.Plan, "planProject": b.Project, "flags": flags, "readOnly": isWeb(w)})
	})
	mux.HandleFunc("POST /api/context/experience/{action}", func(rw http.ResponseWriter, r *http.Request) {
		if isWeb(w) {
			failForbidden(rw, "review decisions require the desktop app")
			return
		}
		var in struct {
			contextops.ReviewEdit
			Project, Ref, Version, Agent, Session, Day string
			RequestID                                  int64
			Enabled, Rollback                          bool
		}
		if !decodeHubJSON(rw, r, &in, false) {
			return
		}
		action := r.PathValue("action")
		if action == "run" {
			run, err := runReview(r.Context(), in.Project, in.Ref, false, time.Now())
			if err != nil {
				fail(rw, err)
				return
			}
			writeJSON(rw, run)
			return
		}
		var flaggedAt time.Time
		if action == "flag" {
			at, err := reviewRequestTime(r.Context(), in.Agent, in.Session, in.Day, in.RequestID)
			if err != nil {
				fail(rw, err)
				return
			}
			flaggedAt = at
		}
		var live contextops.TrialSources
		if action == "plan" || action == "standard" && !in.Rollback {
			projects, err := memgraph.RecallProjects()
			if err != nil {
				fail(rw, err)
				return
			}
			if action == "standard" {
				live = trialSources(projects)
			} else if in.Enabled && !registeredProject(projects, in.Project) {
				fail(rw, errors.New("invalid review project"))
				return
			}
		}
		err := contextops.UpdateReviewBook(func(b *contextops.ReviewBook) error {
			now := time.Now()
			switch action {
			case "plan":
				b.Plan, b.Project = in.Enabled, in.Project
				return nil
			case "flag":
				ref := in.Agent + ":" + in.Session
				if t := b.Tasks[b.Cursors[ref].TaskID]; t != nil && !allowedTask(t) {
					return errors.New("task unavailable")
				}
				return b.FlagRequest(ref, in.RequestID, flaggedAt, now)
			case "edit", "standard":
				if !allowedTask(b.Tasks[in.TaskID]) || in.Field == "merge" && !allowedTask(b.Tasks[in.Value]) {
					return errors.New("task unavailable")
				}
				if action == "edit" {
					return b.Edit(in.ReviewEdit, now)
				}
				return b.SetStandard(in.TaskID, in.Version, in.Rollback, now, live)
			}
			return fmt.Errorf("unknown review action %q", action)
		})
		if err != nil {
			fail(rw, err)
			return
		}
		writeJSON(rw, map[string]bool{"ok": true})
	})
}
