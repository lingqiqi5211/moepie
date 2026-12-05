package gui

import (
	"strings"
	"testing"
	"time"

	"github.com/yetone/magpie/internal/provider"
)

// plugins#1923: the menu bar said a kept 5 hours reset since its reading
// was "100% left". It shows no figure for it, and the tooltip says it
// hasn't been read since its reset.
func TestTrayNotReadSince(t *testing.T) {
	now := time.Now()
	asOf, reset, week := now.Add(-90*time.Minute), now.Add(-30*time.Minute), now.Add(72*time.Hour)
	card := provider.SubscriptionQuota{Provider: "agy-plugin", Name: "Antigravity", AsOf: &asOf, Windows: []provider.QuotaWindow{
		{Name: "5 hours", NotReadSince: &reset},
		{Name: "Weekly", Used: 30, ResetsAt: &week},
	}}
	label, tip := trayCardText(card, now, true, false, nil)
	if !strings.HasPrefix(label, "—") || strings.Contains(label, "100%") {
		t.Errorf("label %q", label)
	}
	want := "reset at " + reset.Local().Format("Jan 2 15:04") + ", not read since"
	if strings.Contains(tip, "100%") || !strings.Contains(tip, want) {
		t.Errorf("tip %q, want %q", tip, want)
	}
}
