package gui

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/yetone/magpie/internal/contextops"
	"github.com/yetone/magpie/internal/gateway"
	"github.com/yetone/magpie/internal/library"
	"github.com/yetone/magpie/internal/memgraph"
	"github.com/yetone/magpie/internal/settings"
)

// Exercise the real session reader and library project resolver, including
// the timestamps, message models and absolute transcript offsets they return.
func reviewFixture(t *testing.T, now time.Time) (project, skill string) {
	t.Helper()
	home := isolateHubTest(t)
	project = filepath.Join(home, "work", "demo")
	dir := filepath.Join(home, "sessions")
	t.Setenv("PI_CODING_AGENT_DIR", filepath.Join(home, "pi"))
	t.Setenv("PI_CODING_AGENT_SESSION_DIR", dir)
	if !strings.HasPrefix(settings.Dir(), home+string(filepath.Separator)) {
		t.Fatal("test needs an isolated Library")
	}
	write := func(path string, data []byte) {
		t.Helper()
		if err := os.MkdirAll(filepath.Dir(path), 0700); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(path, data, 0600); err != nil {
			t.Fatal(err)
		}
	}
	catalog, _ := json.Marshal(map[string]any{"projects": []map[string]string{{"dir": project}}})
	write(filepath.Join(settings.Dir(), "library.json"), catalog)
	skill = filepath.Join(project, library.ProjectSkillsDir("pi"), "debug", "SKILL.md")
	write(skill, []byte("---\nname: debug\n---\nRead all logs.\n"))
	for n, followup := range []string{"漏了检查", "没按要求", "漏了测试", "没按要求执行", "还缺示例"} {
		at := now.UTC().Add(time.Duration(n-4) * time.Hour)
		id := fmt.Sprintf("0199aaaa-1111-7222-8333-%012d", n+1)
		var buf bytes.Buffer
		e := json.NewEncoder(&buf)
		if err := e.Encode(map[string]any{"type": "session", "version": 3, "id": id, "timestamp": at, "cwd": project}); err != nil {
			t.Fatal(err)
		}
		var parent any
		for i, text := range []string{fmt.Sprintf("排查导入 %d", n+1), "Read log", followup, "Checked again"} {
			stamp := at.Add(time.Duration(i+1) * time.Second)
			msg := map[string]any{"role": "user", "timestamp": stamp.UnixMilli(), "content": []map[string]string{{"type": "text", "text": text}}}
			if i%2 > 0 {
				msg["role"], msg["model"], msg["provider"] = "assistant", "model-a", "fixture"
				msg["usage"] = map[string]int{"input": 20, "output": 5, "totalTokens": 25}
			}
			key := fmt.Sprintf("e%07d", i+1)
			if err := e.Encode(map[string]any{"type": "message", "id": key, "parentId": parent, "timestamp": stamp, "message": msg}); err != nil {
				t.Fatal(err)
			}
			parent = key
		}
		write(filepath.Join(dir, at.Format("2006-01-02T15-04-05-000Z_")+id+".jsonl"), buf.Bytes())
	}
	return project, skill
}

func TestExperienceFromIdlePiSessions(t *testing.T) {
	now := time.Now().Truncate(time.Second)
	project, _ := reviewFixture(t, now)
	mux := http.NewServeMux()
	contextHubRoutes(mux, nil)
	call := func(path string, input, output any) {
		t.Helper()
		method := http.MethodGet
		if input != nil {
			method = http.MethodPost
		}
		body, err := json.Marshal(input)
		if err != nil {
			t.Fatal(err)
		}
		rec := httptest.NewRecorder()
		mux.ServeHTTP(rec, httptest.NewRequest(method, "/api/context/experience"+path, bytes.NewReader(body)))
		if rec.Code != 200 {
			t.Fatalf("%s: %d %s", path, rec.Code, rec.Body.String())
		}
		if output != nil {
			if err := json.Unmarshal(rec.Body.Bytes(), output); err != nil {
				t.Fatal(err)
			}
		}
	}
	call("/plan", map[string]any{"enabled": true, "project": project}, nil)
	run, err := runReview(context.Background(), project, "", true, now)
	if err != nil || run.Processed != 4 || run.Active != 1 || run.Failed != 0 {
		t.Fatalf("%+v: %v", run, err)
	}
	var summary struct {
		Counts contextops.ReviewCounts
		Tasks  []struct {
			Task     contextops.ChangeTask
			Revision int
		}
	}
	call("", nil, &summary)
	if summary.Counts.Total != 4 || summary.Counts.States["pending"] != 4 || summary.Counts.Miss != 0 || len(summary.Tasks) != 4 {
		t.Fatalf("%+v", summary)
	}
	for i, row := range summary.Tasks {
		if row.Task.Project != project || row.Task.Model != "model-a" {
			t.Fatal(row.Task)
		}
		var proof struct{ Ask, Reply string }
		call("?taskID="+row.Task.TaskID+"&turn=0", nil, &proof)
		if proof.Ask != fmt.Sprintf("排查导入 %d", 4-i) || proof.Reply != "Read log" {
			t.Fatalf("%+v", proof)
		}
		value := "miss"
		if i%2 == 1 {
			value = "changed"
		}
		call("/edit", contextops.ReviewEdit{TaskID: row.Task.TaskID, Revision: row.Revision, Field: "experience", Value: value}, nil)
	}
	var again contextops.ReviewRun
	call("/run", map[string]string{"project": project}, &again)
	if again.Processed != 0 || again.Failed != 0 {
		t.Fatal(again)
	}
	id := summary.Tasks[0].Task.TaskID
	var detail struct {
		Trial   contextops.StandardChange
		Samples []contextops.ChangeSample
	}
	call("?taskID="+id, nil, &detail)
	if !detail.Trial.Eligible || detail.Trial.Cue != "missing" || detail.Trial.Enable {
		t.Fatalf("%+v", detail.Trial)
	}
	if len(detail.Samples) != 4 || detail.Samples[0].SkillVersion != "" || detail.Samples[0].Completed != nil || detail.Samples[0].Corrections != nil {
		t.Fatalf("inferred skill use or outcome: %+v", detail.Samples)
	}
	var filtered struct {
		Matches int
		Counts  contextops.ReviewCounts
	}
	call("?filter=miss", nil, &filtered)
	if filtered.Matches != 2 || filtered.Counts.Total != 4 {
		t.Fatal(filtered)
	}
	version := detail.Trial.Proposed.Version
	call("/standard", map[string]any{"taskID": id, "version": version}, nil)
	book, err := contextops.ReadReviewBook()
	if err != nil || book.Current(book.Tasks[id]).Standard != version || len(book.Reports) != 1 || book.Reports[0].Counts.Miss != 0 {
		t.Fatalf("trial or snapshot changed: %v", err)
	}
	call("/standard", map[string]any{"taskID": id, "version": version, "rollback": true}, nil)
	call("", nil, &summary)
	if summary.Counts.Miss != 2 || summary.Counts.Total != 4 || summary.Counts.Rated != 4 {
		t.Fatal(summary.Counts)
	}
	if all, err := memgraph.All(); err != nil || len(all) != 0 {
		t.Fatalf("unexpected memory write: %v", err)
	}
}

func TestReviewDecisionFollowsTheSelectedTurn(t *testing.T) {
	now := time.Now().Truncate(time.Second)
	project, _ := reviewFixture(t, now)
	p, err := memgraph.ResolveRecallProject(project)
	if err != nil || p.Space == "" {
		t.Fatalf("project: %+v %v", p, err)
	}
	if _, err := runReview(context.Background(), project, "", false, now); err != nil {
		t.Fatal(err)
	}
	book, err := contextops.ReadReviewBook()
	if err != nil {
		t.Fatal(err)
	}
	_, tasks := book.Summary(project, "pi", time.Time{})
	if len(tasks) != 4 || len(tasks[0].Goals) != 2 {
		t.Fatal("missing review tasks")
	}
	mux := http.NewServeMux()
	contextHubRoutes(mux, nil)
	post := func(path string, input any, code int) (res struct {
		Memory, Created, Superseded memgraph.Memory
		Added                       bool
	}) {
		t.Helper()
		data, err := json.Marshal(input)
		if err != nil {
			t.Fatal(err)
		}
		rec := httptest.NewRecorder()
		mux.ServeHTTP(rec, httptest.NewRequest(http.MethodPost, "/api/memory"+path, bytes.NewReader(data)))
		if rec.Code != code {
			t.Fatalf("%s: %d %s", path, rec.Code, rec.Body.String())
		}
		if code == 200 {
			if err := json.Unmarshal(rec.Body.Bytes(), &res); err != nil {
				t.Fatal(err)
			}
		}
		return
	}
	decision := func(turn int) memgraph.SaveInput {
		g := tasks[0].Goals[turn]
		return memgraph.SaveInput{Title: "Import", Body: "Wait for confirmation", Space: p.Space, Evidence: &memgraph.RecallEvidence{
			TaskID: tasks[0].ID, SessionKey: g.Ref, MessageID: fmt.Sprint(g.Ask.Index), Quote: "unverified copy", RequestID: "123",
		}}
	}
	wrong := decision(0)
	wrong.Space = "global"
	post("", wrong, 400)
	wrong = decision(0)
	wrong.Evidence.SessionKey = tasks[1].Goals[0].Ref
	post("", wrong, 400)
	first := post("", decision(0), 200)
	if !first.Added || first.Memory.Version != 1 || first.Memory.Evidence == nil || first.Memory.Evidence.Quote != "" || first.Memory.Evidence.RequestID != "" {
		t.Fatalf("bad evidence: %+v", first)
	}
	if replay := post("", decision(0), 200); replay.Added || replay.Memory.ID != first.Memory.ID {
		t.Fatal("duplicated the same decision")
	}
	next := decision(1)
	next.Body, next.ExpectedVersion = "Check the queue first", 1
	update := map[string]any{"oldId": first.Memory.ID, "next": next}
	revised := post("/evolve", update, 200)
	if revised.Created.Version != 2 || revised.Superseded.Status != memgraph.StatusSuperseded || revised.Created.Evidence == nil || revised.Created.Evidence.MessageID != next.Evidence.MessageID {
		t.Fatalf("wrong replacement: %+v", revised)
	}
	post("/evolve", update, 400)
	post("", decision(0), 400)
	// A draft may still be on screen after retention cleans up its source.
	dir := filepath.Join(filepath.Dir(filepath.Dir(project)), "sessions")
	if err := os.Rename(dir, dir+"-retired"); err != nil {
		t.Fatal(err)
	}
	next.Body = "Decision without a live source"
	post("", next, 400)
	entries, err := memgraph.All()
	if err != nil || len(entries) != 2 {
		t.Fatalf("got %d decisions: %v", len(entries), err)
	}
}

func TestReviewFlagBelongsToTheSelectedTask(t *testing.T) {
	now := time.Now().Truncate(time.Second)
	project, _ := reviewFixture(t, now)
	mux := keptMux(t)
	contextHubRoutes(mux, nil)
	session := "0199aaaa-1111-7222-8333-000000000001"
	route := ctxRoute(23, "pi", session, 3000, 1000, 200000, 1500)
	route.Time = now.Add(-4 * time.Hour)
	day := route.Time.Format("2006-01-02")
	data, err := json.Marshal(route)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.MkdirAll(gateway.HistoryDir(), 0700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(gateway.HistoryDir(), day+".jsonl"), append(data, '\n'), 0600); err != nil {
		t.Fatal(err)
	}
	post := func(action string, payload any, want int) {
		t.Helper()
		data, err := json.Marshal(payload)
		if err != nil {
			t.Fatal(err)
		}
		rec := httptest.NewRecorder()
		mux.ServeHTTP(rec, httptest.NewRequest("POST", "/api/context/experience/"+action, bytes.NewReader(data)))
		if rec.Code != want {
			t.Fatalf("%s: %d %s", action, rec.Code, rec.Body.String())
		}
	}
	flag := map[string]any{"agent": "pi", "session": "unrelated", "requestID": 23, "day": day}
	post("flag", flag, 400)
	flag["session"] = session
	post("flag", flag, 200)
	if _, err := runReview(context.Background(), project, "", false, now); err != nil {
		t.Fatal(err)
	}
	read := func() *contextops.ReviewBook {
		b, err := contextops.ReadReviewBook()
		if err != nil {
			t.Fatal(err)
		}
		return b
	}
	ref := "pi:" + session
	b := read()
	first := b.Tasks[b.Cursors[ref].TaskID]
	if first == nil || len(first.Requests) != 1 || len(b.Flags) != 0 {
		t.Fatal("single matching task did not receive the request")
	}
	post("edit", contextops.ReviewEdit{TaskID: first.ID, Revision: first.Revision, Field: "split", Value: "1"}, 200)
	post("flag", flag, 200)
	b = read()
	first = b.Tasks[first.ID]
	last := b.Tasks[b.Cursors[ref].TaskID]
	if last == first || len(first.Requests)+len(last.Requests) != 0 || len(b.Flags) != 1 {
		t.Fatal("ambiguous flag was assigned to a task")
	}
	var detail struct{ PendingRequests []contextops.ReviewRequest }
	getJSON(t, mux, "/api/context/experience?taskID="+first.ID, &detail)
	if len(detail.PendingRequests) != 1 || !detail.PendingRequests[0].Time.Equal(route.Time) {
		t.Fatal(detail)
	}
	link := func(task *contextops.ReviewTask, field string, want int) {
		post("edit", contextops.ReviewEdit{TaskID: task.ID, Revision: task.Revision, Field: field, Value: "23"}, want)
	}
	other := b.Tasks[b.Cursors["pi:0199aaaa-1111-7222-8333-000000000002"].TaskID]
	link(other, "request", 400)
	link(first, "request", 200)
	link(last, "request", 400)
	post("flag", flag, 200)
	b = read()
	if len(b.Tasks[first.ID].Requests) != 1 || len(b.Tasks[last.ID].Requests) != 0 || len(b.Flags) != 0 {
		t.Fatal("reflagging moved or duplicated a request")
	}
	link(b.Tasks[first.ID], "unlinkRequest", 200)
	link(last, "dismissRequest", 200)
	if b := read(); len(b.Flags) != 0 || len(b.Tasks[first.ID].Requests) != 0 {
		t.Fatal("flag was not removed")
	}
}

func TestWebCannotMutateReviewOrIssueConnections(t *testing.T) {
	isolateHubTest(t)
	mux := http.NewServeMux()
	contextHubRoutes(mux, webHost{})
	for path, body := range map[string]string{"memory": `{"shared":true}`, "memory/evolve": `{"next":{"evidence":{"taskID":"review"}}}`} {
		rec := httptest.NewRecorder()
		mux.ServeHTTP(rec, httptest.NewRequest(http.MethodPost, "/api/"+path, strings.NewReader(body)))
		if rec.Code != 403 {
			t.Fatalf("%s: %d", path, rec.Code)
		}
	}
	for _, path := range []string{"context/experience/edit", "context/experience/run", "context/experience/plan", "context/experience/standard", "context/changes/apply", "memory/connections/admin", "memory/connections/grant"} {
		rec := httptest.NewRecorder()
		mux.ServeHTTP(rec, httptest.NewRequest(http.MethodPost, "/api/"+path, strings.NewReader("{}")))
		if rec.Code != 403 {
			t.Fatalf("%s: %d", path, rec.Code)
		}
	}
}
