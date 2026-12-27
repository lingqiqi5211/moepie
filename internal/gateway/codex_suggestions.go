package gateway

import (
	"net/http"

	"github.com/yetone/magpie/internal/usage"
)

// codexSuggestionsBeside is where one of the Codex app's prompt-suggestion
// calls (thread_source ambient_suggestions, and the safety check of what
// they found, ambient_suggestion_safety) goes: the model it came asking
// for, from the provider the conversation is on when that provider serves
// it, as Codex's memories go (codexMemoryOn). By its bare name it went on
// Codex's own subscription, or on a group magpie found, whichever the
// conversation was on: one whose turns all went to a relay had its
// suggestions on the ChatGPT account (JJasonsun, #11624). "" leaves it as
// asked: a model the caller or the user named, no conversation of magpie's,
// or a provider without that model. It is not put on the conversation's
// own model then, as a memory is: a suggestion is a long turn that reads
// the project, and the app asks for a small model for it.
//
// The conversation is read as it is now, never waited for (sideOf): the
// call is a turn of many requests, each of which would wait.
func (s *Server) codexSuggestionsBeside(r *http.Request, agent, kind, came, asked string, body []byte) string {
	if agent != "codex" && !fromCodex(r.Header) || usage.PurposeOf(kind) != "kind:ambient_suggestions" {
		return ""
	}
	if came == "" || namedByUser(came, asked) {
		return ""
	}
	lead, _, _ := s.codexLeads.lookup(r, body)
	to := s.servedSession(r, lead)
	if to == "" {
		return ""
	}
	on, why := s.codexMemoryOn(r, to, came, movedCodexFollow)
	if why != "" || on == asked {
		return "" // the conversation's own model
	}
	return on
}
