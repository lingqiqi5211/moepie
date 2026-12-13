package provider

import (
	"context"
	"testing"
	"time"

	"github.com/yetone/magpie/internal/proc"
)

func TestAgyActiveTimelinePersistsCoalescesAndRetainsAnchor(t *testing.T) {
	signIn(t)
	t0 := time.Date(2026, 12, 10, 10, 0, 0, 0, time.UTC)

	NoteAgyActive("a@x.com", "b@x.com", t0)
	// Consecutive duplicate user should coalesce without appending a new row.
	NoteAgyActive("a@x.com", "B@X.COM", t0.Add(5*time.Minute))
	NoteAgyActive("b@x.com", "c@x.com", t0.Add(2*time.Hour))

	all := AgyActiveTimeline(time.Time{})
	if len(all) != 2 {
		t.Fatalf("timeline len=%d (%+v), want 2", len(all), all)
	}
	if all[0].User != "b@x.com" || all[0].Prev != "a@x.com" || !all[0].At.Equal(t0) {
		t.Fatalf("event[0]=%+v, want b@x.com prev=a@x.com at %v", all[0], t0)
	}
	if all[1].User != "c@x.com" || all[1].Prev != "b@x.com" || !all[1].At.Equal(t0.Add(2*time.Hour)) {
		t.Fatalf("event[1]=%+v, want c@x.com prev=b@x.com", all[1])
	}

	// Querying since between event[0] and event[1] keeps event[0] as the
	// pre-since anchor so callers know b@x.com was active at since.
	sub := AgyActiveTimeline(t0.Add(time.Hour))
	if len(sub) != 2 || sub[0].User != "b@x.com" || sub[1].User != "c@x.com" {
		t.Fatalf("timeline since +1h = %+v, want [b@x.com, c@x.com]", sub)
	}

	// Querying after event[1] keeps event[1] as the sole anchor.
	tail := AgyActiveTimeline(t0.Add(3 * time.Hour))
	if len(tail) != 1 || tail[0].User != "c@x.com" {
		t.Fatalf("timeline since +3h = %+v, want [c@x.com]", tail)
	}
}

func TestSwitchAgyLoginAndGuardRecordActiveTimeline(t *testing.T) {
	w := agyWorld(t)
	agyFamily = func(context.Context) ([]proc.Kin, error) {
		return []proc.Kin{{PID: 7001, Args: "agy"}}, nil
	}

	if err := SwitchAgyLogin("b@x.com"); err != nil {
		t.Fatalf("SwitchAgyLogin(b): %v", err)
	}
	ev := AgyActiveTimeline(time.Time{})
	if len(ev) != 1 || ev[0].Prev != "a@x.com" || ev[0].User != "b@x.com" {
		t.Fatalf("after SwitchAgyLogin(b): %+v, want a@x.com -> b@x.com", ev)
	}

	// Switching again to the same active account should stay coalesced.
	if err := SwitchAgyLogin("b@x.com"); err != nil {
		t.Fatalf("SwitchAgyLogin(b) noop: %v", err)
	}
	if ev2 := AgyActiveTimeline(time.Time{}); len(ev2) != 1 {
		t.Fatalf("after noop SwitchAgyLogin(b): %+v, want coalesced 1 event", ev2)
	}

	// Outside sign-in to a third account should stop guard and record transition.
	w.kr.setRaw(agyValue("outside@x.com", "r-out", "acc-out", time.Now().Add(time.Hour)))
	waitForCondition(t, 2*time.Second, func() bool { return !agyGuardActive() }, "guard stop on outside login")

	ev3 := AgyActiveTimeline(time.Time{})
	if len(ev3) != 2 || ev3[1].Prev != "b@x.com" || ev3[1].User != "outside@x.com" {
		t.Fatalf("after outside login: %+v, want b@x.com -> outside@x.com", ev3)
	}
}
