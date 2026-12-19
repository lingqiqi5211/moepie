package gui

import (
	"errors"
	"net/http"

	"github.com/yetone/magpie/internal/memgraph"
)

// Connection secrets are returned once, to the local desktop only. A
// preview follows the same query path as the CLI without recording a read.
func contextRecallRoutes(mux *http.ServeMux, w Windows) {
	mux.HandleFunc("GET /api/memory/connections", func(rw http.ResponseWriter, r *http.Request) {
		projects, err := memgraph.RecallProjects()
		if err != nil {
			fail(rw, err)
			return
		}
		result := map[string]any{"projects": projects, "readOnly": isWeb(w)}
		if !isWeb(w) {
			grants, err := memgraph.RecallGrants()
			if err != nil {
				fail(rw, err)
				return
			}
			usage, corrections, err := memgraph.RecallActivity()
			if err != nil {
				fail(rw, err)
				return
			}
			result["grants"], result["usage"], result["corrections"] = grants, usage, corrections
		}
		writeJSON(rw, result)
	})
	mux.HandleFunc("POST /api/memory/connections/{action}", func(rw http.ResponseWriter, r *http.Request) {
		rw.Header().Set("Cache-Control", "no-store")
		if isWeb(w) {
			failForbidden(rw, "memory connections require the desktop app")
			return
		}
		var in struct {
			ID, Harness, Dir, Text string
			IncludeGlobal          bool
		}
		if !decodeHubJSON(rw, r, &in, false) {
			return
		}
		var err error
		switch action := r.PathValue("action"); action {
		case "grant", "admin":
			var token string
			var grant memgraph.RecallGrant
			if action == "admin" {
				grant, token, err = memgraph.GrantRecallManagement()
			} else {
				grant, token, err = memgraph.GrantRecall(in.Harness, in.Dir, in.IncludeGlobal)
			}
			if err == nil {
				writeJSON(rw, map[string]any{"grant": grant, "token": token})
				return
			}
		case "revoke":
			err = memgraph.RevokeRecall(in.ID)
		case "resolve":
			err = memgraph.ResolveRecallCorrection(in.ID)
		case "preview":
			scope, e := memgraph.PreviewRecall(in.Dir, in.Harness)
			if e != nil {
				fail(rw, e)
				return
			}
			hits, e := scope.Search(memgraph.SearchQuery{Text: in.Text, Limit: 20, WithLinks: true})
			if e != nil {
				fail(rw, e)
				return
			}
			writeJSON(rw, hits)
			return
		default:
			err = errors.New("unsupported connection action")
		}
		if err != nil {
			fail(rw, err)
			return
		}
		writeJSON(rw, map[string]bool{"ok": true})
	})
}
