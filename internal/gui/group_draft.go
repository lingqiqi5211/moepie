package gui

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
	"time"

	"github.com/yetone/magpie/internal/agent"
	"github.com/yetone/magpie/internal/gateway"
	"github.com/yetone/magpie/internal/provider"
	"github.com/yetone/magpie/internal/settings"
)

// draftAsk is how a group draft asks its model: through the gateway this
// magpie serves, as magpie's own work (routed, masked and counted). A
// test sets it to a fake.
var draftAsk = func(ctx context.Context, model, system, user string) (string, error) {
	return completeDraft(served.Load(), ctx, model, system, user)
}

// draftModel is the model a group is drafted with: Settings › Models ›
// Image recognition's pick if available, else gateway.AutoVision(), else
// the first chat model in the catalog.
var draftModel = func() (string, error) {
	if v := strings.TrimSpace(settings.Shared().Vision); v != "" && v != "off" {
		if _, _, ok := provider.Resolve(v); ok {
			return v, nil
		}
		if _, _, ok := provider.FindGroup(v); ok {
			return v, nil
		}
	}
	if m := gateway.AutoVision(); m != "" {
		return m, nil
	}
	for _, e := range provider.Catalog() {
		if e.Group == "" && e.ID != "" {
			return e.ID, nil
		}
	}
	return "", nil
}

func completeDraft(gw *gateway.Server, ctx context.Context, model, system, user string) (string, error) {
	if gw == nil {
		return "", errors.New("the gateway isn't served by this magpie")
	}
	ctx, cancel := context.WithTimeout(ctx, 120*time.Second)
	defer cancel()
	payload := map[string]any{
		"model": model,
		"messages": []map[string]string{
			{"role": "system", "content": system},
			{"role": "user", "content": user},
		},
		"max_tokens": 8192,
		"stream":     false,
	}
	b, err := json.Marshal(payload)
	if err != nil {
		return "", err
	}
	req, err := http.NewRequestWithContext(ctx, http.MethodPost, "http://magpie/v1/chat/completions", bytes.NewReader(b))
	if err != nil {
		return "", err
	}
	req.Header.Set("Content-Type", "application/json")
	req.Header.Set("User-Agent", gateway.VisionAgent)
	rec := httptest.NewRecorder()
	gw.Handler().ServeHTTP(rec, req)
	if rec.Code != http.StatusOK {
		var e struct {
			Error struct {
				Message string `json:"message"`
			} `json:"error"`
		}
		if json.Unmarshal(rec.Body.Bytes(), &e) == nil && strings.TrimSpace(e.Error.Message) != "" {
			return "", errors.New(strings.TrimSpace(e.Error.Message))
		}
		return "", fmt.Errorf("%s answered %d", model, rec.Code)
	}
	var out struct {
		Choices []struct {
			Message struct {
				Content string `json:"content"`
			} `json:"message"`
		} `json:"choices"`
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &out); err != nil {
		return "", err
	}
	if len(out.Choices) == 0 {
		return "", fmt.Errorf("%s gave no answer", model)
	}
	return out.Choices[0].Message.Content, nil
}

// errDraftNoModel is the error of a draft with no model to ask.
var errDraftNoModel = errors.New("no model can draft a group: switch on a provider with a model that sees, or pick one in Settings › Models")

// draftReply is a draft as the GUI shows it, with the model that made it.
type draftReply struct {
	provider.Draft
	Model string `json:"model"`
}

// draftStep is how far a draft under way has got, as its page polls it
// while it waits: the model asked, and which ask this is (past 1, the
// answer before was refused and the model is asked again).
type draftStep struct {
	Model string `json:"model"`
	Try   int    `json:"try"`
}

// draftJobs holds each draft under way by the job id its page gave it,
// until its request ends.
var draftJobs sync.Map // string → draftStep

// groupDraftRoute drafts a routing group from what the user says they
// want (provider.DraftGroup). Nothing is saved: the GUI shows the draft,
// and the user's Create saves it through groups/save. A draft given a
// job reports its steps at GET groups/draft?job= while it runs.
func groupDraftRoute(mux *http.ServeMux) {
	mux.HandleFunc("POST /api/groups/draft", func(rw http.ResponseWriter, r *http.Request) {
		var ask struct {
			provider.DraftAsk
			Job string `json:"job"`
		}
		if err := json.NewDecoder(r.Body).Decode(&ask); err != nil {
			fail(rw, err)
			return
		}
		model, err := draftModel()
		if err == nil && model == "" {
			err = errDraftNoModel
		}
		if err != nil {
			fail(rw, err)
			return
		}
		for _, a := range agent.All() {
			ask.Agents = append(ask.Agents, [2]string{a.ID, a.Name})
		}
		if job := ask.Job; job != "" {
			draftJobs.Store(job, draftStep{Model: model})
			defer draftJobs.Delete(job)
			ask.Step = func(try int) { draftJobs.Store(job, draftStep{Model: model, Try: try}) }
		}
		d, err := provider.DraftGroup(r.Context(), ask.DraftAsk, func(ctx context.Context, system, user string) (string, error) {
			return draftAsk(ctx, model, system, user)
		})
		if err != nil {
			fail(rw, err)
			return
		}
		writeJSON(rw, draftReply{Draft: d, Model: model})
	})
	mux.HandleFunc("GET /api/groups/draft", func(rw http.ResponseWriter, r *http.Request) {
		st, ok := draftJobs.Load(r.URL.Query().Get("job"))
		if !ok {
			rw.WriteHeader(http.StatusNoContent)
			return
		}
		writeJSON(rw, st)
	})
}

// groupPlanRoute is where a group, drafted or saved, would send requests
// now, under the routing its editor has picked (humorce on Discord): the
// gateway's own plan of it over the state it has now, made dry
// (gateway.PlanGroup) — no request sent, nothing recorded, no pool's turn
// moved. A draft not named yet is planned as "draft": no group of the
// user's has that pool's turns.
func groupPlanRoute(mux *http.ServeMux) {
	mux.HandleFunc("POST /api/groups/plan", func(rw http.ResponseWriter, r *http.Request) {
		var ask struct {
			Group provider.Group `json:"group"`
		}
		if err := json.NewDecoder(r.Body).Decode(&ask); err != nil {
			fail(rw, err)
			return
		}
		if strings.TrimSpace(ask.Group.ID) == "" && provider.GroupSlug(ask.Group.Name) == "" {
			ask.Group.ID = "draft"
		}
		g, err := provider.CheckGroup(ask.Group)
		if err != nil {
			fail(rw, err)
			return
		}
		writeJSON(rw, gateway.PlanGroup(g))
	})
}
