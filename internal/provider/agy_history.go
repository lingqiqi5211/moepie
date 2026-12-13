package provider

import (
	"encoding/json"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"time"

	"github.com/yetone/magpie/internal/filememo"
	"github.com/yetone/magpie/internal/settings"
)

const (
	agyActiveKept = 45 * 24 * time.Hour
	agyActiveMax  = 1000
)

// AgyActiveEvent records a known change (or confirmed observation) of agy's OS
// keyring account, used by package usage to attribute direct agy session calls
// across multi-account switches.
type AgyActiveEvent struct {
	At   time.Time `json:"at"`
	User string    `json:"user"`
	Prev string    `json:"prev,omitempty"`
}

var agyActiveMu sync.Mutex

func agyActivePath() string { return filepath.Join(settings.Dir(), "agy-active-history.json") }

func parseAgyActiveHistory(b []byte) ([]AgyActiveEvent, error) {
	var raw []AgyActiveEvent
	if err := json.Unmarshal(b, &raw); err != nil {
		return nil, nil
	}
	out := make([]AgyActiveEvent, 0, len(raw))
	for _, ev := range raw {
		ev.User = strings.TrimSpace(ev.User)
		ev.Prev = strings.TrimSpace(ev.Prev)
		if ev.At.IsZero() || ev.User == "" {
			continue
		}
		if strings.EqualFold(ev.Prev, ev.User) {
			ev.Prev = ""
		}
		out = append(out, ev)
	}
	slices.SortStableFunc(out, func(a, b AgyActiveEvent) int { return a.At.Compare(b.At) })
	return out, nil
}

// NoteAgyActive records that agy's keyring held user at time at (optionally
// transitioning from prev immediately before at). Consecutive identical users
// are coalesced so repeated switches or refreshes do not grow the file.
func NoteAgyActive(prev, user string, at time.Time) {
	user = strings.TrimSpace(user)
	prev = strings.TrimSpace(prev)
	if user == "" {
		return
	}
	if at.IsZero() {
		at = time.Now()
	}
	at = at.UTC().Truncate(time.Millisecond)
	if strings.EqualFold(prev, user) {
		prev = ""
	}

	agyActiveMu.Lock()
	defer agyActiveMu.Unlock()

	path := agyActivePath()
	var events []AgyActiveEvent
	if b, err := os.ReadFile(path); err == nil {
		events, _ = parseAgyActiveHistory(b)
	}

	// Keep the latest entry prior to the retention cutoff so queries right
	// after the cutoff still know who was active when it began.
	cut := at.Add(-agyActiveKept)
	if len(events) > 0 {
		i, _ := slices.BinarySearchFunc(events, cut, func(e AgyActiveEvent, t time.Time) int { return e.At.Compare(t) })
		if i > 0 {
			i--
		}
		events = events[i:]
	}

	ev := AgyActiveEvent{At: at, User: user, Prev: prev}
	if n := len(events); n > 0 && !at.Before(events[n-1].At) {
		if strings.EqualFold(events[n-1].User, user) {
			return // already recorded as active on this account
		}
		events = append(events, ev)
	} else {
		events = append(events, ev)
		slices.SortStableFunc(events, func(a, b AgyActiveEvent) int { return a.At.Compare(b.At) })
		// Drop adjacent duplicate users introduced by out-of-order insertion.
		dedup := events[:0]
		for _, e := range events {
			if len(dedup) > 0 && strings.EqualFold(dedup[len(dedup)-1].User, e.User) {
				continue
			}
			dedup = append(dedup, e)
		}
		events = dedup
	}

	if len(events) > agyActiveMax {
		events = events[len(events)-agyActiveMax:]
	}
	b, err := json.Marshal(events)
	if err != nil {
		return
	}
	_ = writePrivate(path, b)
}

// AgyActiveTimeline returns recorded agy keyring account events since since,
// including the single event immediately preceding since (when present) so
// callers know which account was already active at since.
func AgyActiveTimeline(since time.Time) []AgyActiveEvent {
	events, err := filememo.Read("agy-active-history", agyActivePath(), parseAgyActiveHistory)
	if err != nil || len(events) == 0 {
		return nil
	}
	if since.IsZero() {
		return slices.Clone(events)
	}
	i, _ := slices.BinarySearchFunc(events, since, func(e AgyActiveEvent, t time.Time) int { return e.At.Compare(t) })
	if i > 0 {
		i--
	}
	return slices.Clone(events[i:])
}
