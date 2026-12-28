package gateway

import (
	"crypto/sha256"
	"fmt"
	"testing"
	"time"

	"github.com/yetone/magpie/internal/provider"
)

func resetAffinityMapsForTest(t *testing.T) {
	t.Helper()
	fresh(t)
	was := sticksFlushAfter
	sticksFlushAfter = time.Hour
	clearAll := func() {
		sticks.Lock()
		sticks.m = map[string]stick{}
		sticks.opening = map[string]stick{}
		sticks.from, sticks.mod = "", time.Time{}
		sticks.Unlock()
		refusedSeals.Lock()
		refusedSeals.m = map[string]sealsRefused{}
		refusedSeals.Unlock()
		turnRules.Lock()
		turnRules.m = map[string]turnRule{}
		turnRules.compacted = map[string]compaction{}
		turnRules.Unlock()
	}
	clearAll()
	t.Cleanup(func() {
		flushSticks()
		sticksFlushAfter = was
		clearAll()
	})
}

// High-cardinality short conversations within stickKeep (30 days) must not
// grow sticks.m past 2*sticksKept or scan on every request past sticksKept:
// once past 2*sticksKept, the oldest entries go down to sticksKept while
// renewed and newer conversations stay (#10395).
func TestAnsweredBoundsSticksInMemory(t *testing.T) {
	resetAffinityMapsForTest(t)
	c := candidate{p: provider.Provider{ID: "a", Key: "k"}, model: "m", rest: "a"}
	base := time.Now().Add(-20 * time.Minute)

	sticks.Lock()
	sticks.m["a/m|expired"] = stick{rest: "a", who: c.who(), model: "m", turn: 1, at: base.Add(-stickKeep - time.Hour)}
	sticks.m["a/m|stale"] = stick{rest: "a", who: c.who(), model: "m", turn: 1, at: base}
	sticks.m["a/m|renewed"] = stick{rest: "a", who: c.who(), model: "m", turn: 1, at: base.Add(time.Second)}
	for i := range sticksKept*2 - 3 {
		sticks.m[fmt.Sprintf("a/m|old-%05d", i)] = stick{
			rest: "a", who: c.who(), model: "m", turn: 1,
			at: base.Add(time.Minute + time.Duration(i)*time.Millisecond),
		}
	}
	sticks.Unlock()

	// Renew the early conversation before crossing 2*sticksKept.
	answered("a/m|renewed", c, 2, Usage{Input: 2048})
	sticks.Lock()
	atCap := len(sticks.m)
	sticks.Unlock()
	if atCap != sticksKept*2 {
		t.Fatalf("at high-water mark sticks.m has %d entries, want %d", atCap, sticksKept*2)
	}

	// One new conversation crosses 2*sticksKept: expired goes, and the oldest
	// fresh entries are evicted back to sticksKept.
	answered("a/m|newest", c, 1, Usage{Input: 1024})

	sticks.Lock()
	got := len(sticks.m)
	_, hasExpired := sticks.m["a/m|expired"]
	_, hasStale := sticks.m["a/m|stale"]
	_, hasRenewed := sticks.m["a/m|renewed"]
	_, hasNewest := sticks.m["a/m|newest"]
	sticks.Unlock()

	if got != sticksKept {
		t.Fatalf("after crossing %d, sticks.m holds %d conversations, want %d", sticksKept*2, got, sticksKept)
	}
	if hasExpired || hasStale {
		t.Fatalf("eviction kept expired=%v or oldest fresh stale=%v", hasExpired, hasStale)
	}
	if !hasRenewed || !hasNewest {
		t.Fatalf("eviction dropped renewed=%v or newest=%v", hasRenewed, hasNewest)
	}
}

func TestSiblingConversationMapsBoundedInMemory(t *testing.T) {
	t.Run("refusedSeals", func(t *testing.T) {
		resetAffinityMapsForTest(t)
		seal := sha256.Sum256([]byte("enc-foreign"))
		base := time.Now().Add(-20 * time.Minute)
		refusedSeals.Lock()
		refusedSeals.m["g|stale|acct-a"] = sealsRefused{at: base, seals: map[[sha256.Size]byte]bool{seal: true}}
		for i := range sticksKept*2 - 1 {
			refusedSeals.m[fmt.Sprintf("g|conv-%05d|acct-a", i)] = sealsRefused{
				at:    base.Add(time.Minute + time.Duration(i)*time.Millisecond),
				seals: map[[sha256.Size]byte]bool{seal: true},
			}
		}
		refusedSeals.Unlock()

		noteRefused("g|newest", "acct-a", [][sha256.Size]byte{seal})

		refusedSeals.Lock()
		got := len(refusedSeals.m)
		_, hasStale := refusedSeals.m["g|stale|acct-a"]
		refusedSeals.Unlock()
		if got != sticksKept {
			t.Fatalf("refusedSeals.m holds %d entries past %d, want %d", got, sticksKept*2, sticksKept)
		}
		if hasStale {
			t.Fatal("refusedSeals.m kept the oldest entry past capacity")
		}
		body := []byte(`{"input":[{"type":"reasoning","encrypted_content":"enc-foreign"},{"type":"message","role":"user","content":"hi"}]}`)
		if _, stripped := withoutRefused("g|newest", "acct-a", body); !stripped {
			t.Fatal("refusedSeals.m dropped the newest refused seal")
		}
	})

	t.Run("turnRules", func(t *testing.T) {
		resetAffinityMapsForTest(t)
		wasClock := ruleClock
		now := time.Date(2026, 12, 16, 12, 0, 0, 0, time.UTC)
		ruleClock = func() time.Time { return now }
		t.Cleanup(func() { ruleClock = wasClock })

		g := provider.Group{
			ID:    "g",
			Name:  "G",
			Rules: []provider.Rule{{Tokens: 1, Use: "a/big"}},
		}
		ms := []provider.Member{{ID: "a/big", Provider: provider.Provider{ID: "a"}, Model: "big"}}
		req := &Request{Messages: []Message{{Role: "user", Parts: []Part{{Kind: Text, Text: "hello world"}}}}}

		ruleFor("group:g|stale|open", g, ms, req, "", nil)
		now = now.Add(time.Second)
		ruleFor("group:g|active|open", g, ms, req, "", nil)
		for i := range sticksKept*2 - 2 {
			now = now.Add(time.Millisecond)
			ruleFor(fmt.Sprintf("group:g|conv-%05d|open", i), g, ms, req, "", nil)
		}
		// Answering an earlier conversation renews its recency via tr.answered.
		now = now.Add(time.Second)
		ruleAnswered("group:g|active|open", Usage{Input: 2048}, cacheCold)

		now = now.Add(time.Second)
		ruleFor("group:g|newest|open", g, ms, req, "", nil)

		turnRules.Lock()
		got := len(turnRules.m)
		_, hasStale := turnRules.m["group:g|stale|open"]
		_, hasActive := turnRules.m["group:g|active|open"]
		_, hasNewest := turnRules.m["group:g|newest|open"]
		turnRules.Unlock()
		if got != sticksKept {
			t.Fatalf("turnRules.m holds %d entries past %d, want %d", got, sticksKept*2, sticksKept)
		}
		if hasStale {
			t.Fatal("turnRules.m kept the oldest entry past capacity")
		}
		if !hasActive || !hasNewest {
			t.Fatalf("turnRules.m dropped active=%v or newest=%v", hasActive, hasNewest)
		}
	})
}
