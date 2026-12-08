package gateway

import (
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/yetone/magpie/internal/provider"
	"github.com/yetone/magpie/internal/testenv"
)

// How long a session kept past a refused turn waits: the reset the
// refusal names, else the account's used-up windows' latest, else five
// hours; an hour over, no less than a run waits and no more than
// longestQuota.
func TestQuotaShelfFor(t *testing.T) {
	testenv.SetHome(t, t.TempDir())
	now := time.Now()
	owner := "claude\x00quota-shelf-user"
	if got := quotaShelfFor(owner, "You've hit your limit", now); got != quotaShelfUnsaid+quotaShelfMargin {
		t.Fatalf("unsaid: %v", got)
	}
	if got := quotaShelfFor(owner, fmt.Sprintf("usage limit reached|%d", now.Add(2*time.Hour).Unix()), now); got < 3*time.Hour-time.Minute || got > 3*time.Hour+time.Minute {
		t.Fatalf("said in the refusal: %v", got)
	}
	provider.NoteClaudeLimits("quota-shelf-user", []provider.ClaudeLimit{
		{Kind: "five_hour", Used: 1, ResetsAt: now.Add(90 * time.Minute).Unix()},
		{Kind: "seven_day", Used: 0.4, ResetsAt: now.Add(100 * time.Hour).Unix()},
	})
	if got := quotaShelfFor(owner, "You've hit your limit · resets 9pm", now); got < 150*time.Minute-time.Minute || got > 150*time.Minute+time.Minute {
		t.Fatalf("the account's used-up window: %v", got)
	}
	if got := quotaShelfFor(owner, fmt.Sprintf("usage limit reached|%d", now.Add(30*24*time.Hour).Unix()), now); got != quotaShelfLongest {
		t.Fatalf("bound: %v", got)
	}
	if got := quotaShelfFor(owner, fmt.Sprintf("usage limit reached|%d", now.Add(time.Minute).Unix()), now); got < idleLongest {
		t.Fatalf("less than a run waits: %v", got)
	}
}

// keepForReset cuts a resumed session back to fromLen before the refused
// turn, keeps it on the shelf with an expiry past the reset, and persists
// it across a gateway restart via claude-shelf.json.
func TestKeepForResetCutsAndSurvivesRestart(t *testing.T) {
	home := t.TempDir()
	testenv.SetHome(t, home)
	dir := filepath.Join(home, ".claude", "projects", "work")
	if err := os.MkdirAll(dir, 0o755); err != nil {
		t.Fatal(err)
	}
	sid := "orig-session-1"
	head := `{"type":"user","uuid":"u1","sessionId":"` + sid + `","message":{"role":"user","content":"ALPHA"}}` + "\n" +
		`{"type":"assistant","uuid":"a1","sessionId":"` + sid + `","message":{"role":"assistant","content":[{"type":"text","text":"reply 1"}]}}` + "\n"
	tail := `{"type":"user","uuid":"u2","sessionId":"` + sid + `","message":{"role":"user","content":"BETA"}}` + "\n" +
		`{"type":"assistant","uuid":"err","sessionId":"` + sid + `","isApiErrorMessage":true}` + "\n"
	if err := os.WriteFile(filepath.Join(dir, sid+".jsonl"), []byte(head+tail), 0o600); err != nil {
		t.Fatal(err)
	}

	b := newSubscriptionBridge()
	owner := "claude\x00reset@example.com"
	req := &Request{
		Model: "claude-sonnet-5",
		Messages: []Message{
			{Role: "user", Parts: []Part{{Kind: Text, Text: "ALPHA"}}},
			{Role: "assistant", Parts: []Part{{Kind: Text, Text: "reply 1"}}},
			{Role: "user", Parts: []Part{{Kind: Text, Text: "BETA"}}},
		},
	}
	run := &subscriptionRun{
		sessionID: sid,
		sessions:  []string{dir},
		fromLen:   int64(len(head)),
	}
	resets := time.Now().Add(2 * time.Hour).Unix()
	b.keepForReset(run, req, owner, fmt.Sprintf("usage limit reached|%d", resets))

	b.mu.Lock()
	var kept *savedSession
	for _, s := range b.shelf {
		kept = s
	}
	b.mu.Unlock()
	if kept == nil {
		t.Fatal("keepForReset shelved nothing")
	}
	if kept.session == sid {
		t.Fatal("keepForReset did not copy into a new session id")
	}
	cutBytes, err := os.ReadFile(filepath.Join(dir, kept.session+".jsonl"))
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(string(cutBytes), "ALPHA") || strings.Contains(string(cutBytes), "BETA") || !strings.Contains(string(cutBytes), kept.session) {
		t.Fatalf("cut session content unexpected:\n%s", cutBytes)
	}

	// Survives gateway restart via claude-shelf.json
	b.abortAll()
	raw, err := os.ReadFile(shelfPath())
	if err != nil || !strings.Contains(string(raw), kept.session) || !strings.Contains(string(raw), `"until"`) {
		t.Fatalf("shelf file missing kept session or until: %v %s", err, raw)
	}

	b2 := newSubscriptionBridge()
	t.Cleanup(b2.abortAll)
	got := b2.unshelve(req, owner)
	if got == nil || got.session != kept.session {
		t.Fatalf("after restart unshelve = %+v, want session %s", got, kept.session)
	}
}
