package gui

import (
	"encoding/json"
	"errors"
	"net/http"
	"strconv"

	"github.com/yetone/magpie/internal/contextops"
	"github.com/yetone/magpie/internal/filelock"
)

func contextChangeRoutes(mux *http.ServeMux, w Windows) {
	mux.HandleFunc("GET /api/context/changes", func(rw http.ResponseWriter, r *http.Request) {
		q := r.URL.Query()
		limit, _ := strconv.Atoi(q.Get("limit"))
		filter := contextops.ChangeFilter{Project: q.Get("project"), Agent: q.Get("agent")}
		if id := q.Get("taskID"); id != "" {
			b, err := contextops.ReadReviewBook()
			if err != nil {
				fail(rw, err)
				return
			}
			filter.Task = b.ResolveTask(id)
			if !allowedTask(filter.Task) {
				failForbidden(rw, "task unavailable")
				return
			}
			// A continuation may be from a different harness.
			filter.Project, filter.Agent = filter.Task.Project, ""
		}
		changes, err := contextops.ListChanges(filter, limit)
		if err != nil {
			fail(rw, err)
			return
		}
		writeJSON(rw, map[string]any{"changes": changes, "readOnly": isWeb(w)})
	})

	handleContextChange(mux, w, "preview", func(in contextops.ChangeProposal) (contextops.ChangeView, error) {
		book, err := contextops.ReadReviewBook()
		if err != nil {
			return contextops.ChangeView{}, err
		}
		task := book.Tasks[in.Task.TaskID]
		if !allowedTask(task) || !book.Complete(task) || changeSource(task) != in.Task {
			return contextops.ChangeView{}, errors.New("task changed, reopen the review before proposing a change")
		}
		return contextops.PreviewChange(in)
	})
	type changeID struct {
		ID string `json:"id"`
	}
	handleContextChange(mux, w, "apply", func(in changeID) (contextops.ChangeView, error) {
		return contextops.ApplyChange(in.ID)
	})
	handleContextChange(mux, w, "undo", func(in changeID) (contextops.ChangeView, error) {
		return contextops.UndoChange(in.ID)
	})
	handleContextChange(mux, w, "sample", func(in struct {
		ID     string                  `json:"id"`
		Sample contextops.ChangeSample `json:"sample"`
	}) (contextops.ChangeView, error) {
		return contextops.RecordChangeSample(in.ID, in.Sample)
	})
}

func handleContextChange[T any](mux *http.ServeMux, w Windows, action string, run func(T) (contextops.ChangeView, error)) {
	mux.HandleFunc("POST /api/context/changes/"+action, func(rw http.ResponseWriter, r *http.Request) {
		if isWeb(w) {
			failForbidden(rw, "behavior changes are read-only from the web UI")
			return
		}
		var in T
		if !decodeHubJSON(rw, r, &in, false) {
			return
		}
		out, err := run(in)
		if err != nil {
			if errors.Is(err, contextops.ErrChangeDrift) || errors.Is(err, filelock.ErrHeld) {
				rw.Header().Set("Content-Type", "application/json")
				rw.WriteHeader(http.StatusConflict)
				_ = json.NewEncoder(rw).Encode(map[string]string{"error": err.Error()})
				return
			}
			fail(rw, err)
			return
		}
		writeJSON(rw, out)
	})
}
