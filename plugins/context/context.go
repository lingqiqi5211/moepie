// Package context is the Context Hub page: cross-asset review, memory graph,
// distillation & promotion, compaction/tool tuning, and safe dry-run cleanup.
package context

import "github.com/yetone/magpie/internal/pluginrt"

func init() {
	pluginrt.Register(pluginrt.Manifest{
		ID:       "context",
		API:      "^1",
		Requires: []string{"window"},
		Name:     "Context",
		Sub:      "Review, organize, clean and tune your agents' context, memory, skills and tools",
		Group:    pluginrt.GroupPages,
		Order:    6,
		Where:    []string{"Insights › Context"},
		Parts:    []pluginrt.Part{{Slot: "nav.page", Key: "context"}},
		Client:   []string{"i18n.js", "context.css", "client.js", "window.js", "changes.js", "experience.js", "connections.js", "review.js", "memory.js", "organize.js", "tune.js", "clean.js"},
	})
}
