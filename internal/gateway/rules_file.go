package gateway

import (
	"encoding/json"
	"os"
	"path/filepath"
	"slices"
	"sync"
	"time"

	"github.com/yetone/magpie/internal/edit"
	"github.com/yetone/magpie/internal/provider"
	"github.com/yetone/magpie/internal/steady"
)

// What a group's rules kept of each conversation (turnRules) is kept on
// disk too, beside who answered it (affinity.json), so a conversation goes
// on after a restart as it would have without one. Held in memory only, an
// update lost it: the turn after it was decided afresh, a lower reasoning
// pick was taken while the vendor's cache of the conversation was warm
// under the higher one (keepsEffort), the member the cache kept it on
// (keepsMember) was no longer known, and the conversation was read from
// the cache no more (unscientific-9 on Discord: after updating magpie, the
// conversation resumed went from Effort max to none and read ~640 tokens
// from the cache, 387K the turn before).

// rulesKept bounds the file to the latest conversations: one resumed after
// a restart is one of them.
const rulesKept = 1024

func rulesPath() string { return filepath.Join(filepath.Dir(provider.Path()), "turn-rules.json") }

// rulesRead is the file turnRules last read, and as it was then: read
// again when it changed (a restart, the magpie that handed over wrote it).
var rulesRead struct {
	sync.Mutex
	from string
	mod  time.Time
}

// forgetRulesRead has the file read again at the next look, as a new
// magpie would.
func forgetRulesRead() {
	rulesRead.Lock()
	rulesRead.from, rulesRead.mod = "", time.Time{}
	rulesRead.Unlock()
}

// rulesFlush is the write noteRules has waiting, for the file at path.
var rulesFlush struct {
	sync.Mutex
	pending bool
	path    string
}

var rulesSaving sync.Mutex

// savedRule is a turnRule as the file has it.
type savedRule struct {
	Turn     int           `json:"turn"`
	Use      string        `json:"use,omitempty"`
	N        int           `json:"n,omitempty"`
	At       time.Time     `json:"at"`
	Input    int           `json:"input,omitempty"`
	Intent   string        `json:"intent,omitempty"`
	Effort   string        `json:"effort,omitempty"`
	Wanted   string        `json:"wanted,omitempty"`
	Answered time.Time     `json:"answered,omitzero"`
	Size     int           `json:"size,omitempty"`
	Hour     int           `json:"hour,omitempty"`
	HourAt   time.Time     `json:"hourAt,omitzero"`
	Cold     time.Duration `json:"cold,omitempty"`
}

func saveRule(tr turnRule) savedRule {
	return savedRule{Turn: tr.turn, Use: tr.use, N: tr.n, At: tr.at, Input: tr.input, Intent: tr.intent,
		Effort: tr.effort, Wanted: tr.wanted, Answered: tr.answered, Size: tr.size,
		Hour: tr.hour.tokens, HourAt: tr.hour.at, Cold: tr.cold}
}

func (s savedRule) rule() turnRule {
	return turnRule{turn: s.Turn, use: s.Use, n: s.N, at: s.At, input: s.Input, intent: s.Intent,
		effort: s.Effort, wanted: s.Wanted, answered: s.Answered, size: s.Size,
		hour: hourCache{tokens: s.Hour, at: s.HourAt}, cold: s.Cold}
}

// ruleOf is what the rules kept of key, read from the file again when it
// isn't known here and the file changed since it was last read: after a
// restart, or written by the magpie that handed over. Called with
// turnRules held. A file that can't be read or parsed adds nothing: the
// turn is decided as a new one is.
func ruleOf(key string) (turnRule, bool) {
	if tr, ok := turnRules.m[key]; ok {
		return tr, true
	}
	path := rulesPath()
	fi, err := os.Stat(path)
	if err != nil {
		return turnRule{}, false
	}
	rulesRead.Lock()
	same := path == rulesRead.from && fi.ModTime().Equal(rulesRead.mod)
	if !same {
		rulesRead.from, rulesRead.mod = path, fi.ModTime()
	}
	rulesRead.Unlock()
	if same {
		return turnRule{}, false
	}
	b, err := os.ReadFile(path)
	if err != nil {
		return turnRule{}, false
	}
	var saved map[string]savedRule
	if decodeJSON(b, &saved) != nil {
		return turnRule{}, false
	}
	now := ruleClock()
	for k, v := range saved {
		if now.Sub(v.At) > stickKeep {
			continue
		}
		if cur, ok := turnRules.m[k]; ok && !cur.at.Before(v.At) {
			continue // what this magpie knows is newer
		}
		turnRules.m[k] = v.rule()
	}
	// read before the trim: the file's may be the oldest of them all, and
	// it is what this request asked for
	tr, ok := turnRules.m[key]
	trimRules(now)
	return tr, ok
}

// noteRules has the file written within sticksFlushAfter (at once in a
// test binary), as noteSticks has affinity.json. Called without turnRules
// held.
func noteRules() {
	if sticksFlushAfter <= 0 {
		saveRules()
		return
	}
	path := rulesPath()
	rulesFlush.Lock()
	if rulesFlush.pending && rulesFlush.path == path {
		rulesFlush.Unlock()
		return
	}
	rulesFlush.pending, rulesFlush.path = true, path
	rulesFlush.Unlock()
	time.AfterFunc(sticksFlushAfter, func() { flushRulesAt(path) })
}

// flushRulesAt writes the file at path when a write for it is waiting.
func flushRulesAt(path string) {
	rulesFlush.Lock()
	if !rulesFlush.pending || rulesFlush.path != path {
		rulesFlush.Unlock()
		return
	}
	rulesFlush.pending = false
	rulesFlush.Unlock()
	if path == rulesPath() {
		saveRules()
	}
}

// saveRules writes the latest conversations' rules to the file, only for
// this user to read.
func saveRules() {
	rulesSaving.Lock()
	defer rulesSaving.Unlock()
	rulesFlush.Lock()
	if rulesFlush.path == rulesPath() {
		rulesFlush.pending = false // this write is the one waiting
	}
	rulesFlush.Unlock()
	now := ruleClock()
	type kept struct {
		k string
		v savedRule
	}
	var ks []kept
	turnRules.Lock()
	for k, tr := range turnRules.m {
		if now.Sub(tr.at) <= stickKeep {
			ks = append(ks, kept{k, saveRule(tr)})
		}
	}
	turnRules.Unlock()
	path := rulesPath()
	if len(ks) == 0 {
		if _, err := os.Stat(path); err != nil {
			return // nothing kept, and no file to say so
		}
	}
	slices.SortFunc(ks, func(a, b kept) int { return b.v.At.Compare(a.v.At) })
	ks = ks[:min(len(ks), rulesKept)]
	out := make(map[string]savedRule, len(ks))
	for _, k := range ks {
		out[k.k] = k.v
	}
	b, err := json.Marshal(out)
	if err != nil {
		return
	}
	if os.MkdirAll(filepath.Dir(path), 0o700) != nil {
		return
	}
	target, err := edit.Target(path) // a symlink stays, its target written
	if err != nil {
		return
	}
	tmp := target + ".magpie-tmp"
	if os.WriteFile(tmp, b, 0o600) != nil {
		return
	}
	if steady.Rename(tmp, target) != nil {
		os.Remove(tmp)
		return
	}
	if fi, err := os.Stat(path); err == nil {
		rulesRead.Lock()
		// what this magpie wrote isn't read back as another's
		rulesRead.from, rulesRead.mod = path, fi.ModTime()
		rulesRead.Unlock()
	}
}
