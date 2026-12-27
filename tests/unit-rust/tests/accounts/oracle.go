// Offline 0.1.17 reference (53919f2f82). The savedLogin declaration and pure
// functions below are from internal/provider, with comments omitted. This reads
// only synthetic cases supplied on the command line. No app or agent imports.
package main

import (
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"os"
	"reflect"
	"slices"
	"sort"
	"strings"
	"time"
	"unicode"
	"unicode/utf8"
)

const (
	AccountModeProxy  = "proxy"
	AccountModeSwitch = "switch"
	AccountModeDirect = "direct"
	AccountModeACP    = "acp"
	MaxAccountName    = 64
	MaxKeyWeight      = 1000
	MinCap            = 1
	MaxCap            = 99
)

type savedLogin struct {
	ID         string          `json:"id,omitempty"`
	Order      int             `json:"order,omitempty"`
	Agent      string          `json:"agent"`
	User       string          `json:"user"`
	Plan       string          `json:"plan,omitempty"`
	AccessSKU  string          `json:"accessSku,omitempty"`
	Seen       time.Time       `json:"seen"`
	On         bool            `json:"on,omitempty"`
	Auth       json.RawMessage `json:"auth"`
	Profile    json.RawMessage `json:"profile,omitempty"`
	Home       string          `json:"home,omitempty"`
	First      bool            `json:"first,omitempty"`
	Project    string          `json:"project,omitempty"`
	AgyUnified string          `json:"agyUnified,omitempty"`
	Renewed    time.Time       `json:"renewed,omitzero"`
	Lapsed     string          `json:"lapsed,omitempty"`
	AccessOnly bool            `json:"accessOnly,omitempty"`
	Refused    string          `json:"refused,omitempty"`
	Hidden     string          `json:"hidden,omitempty"`
	Paused     bool            `json:"paused,omitempty"`
	OffUntil   string          `json:"offUntil,omitempty"`
	Held       bool            `json:"held,omitempty"`
	was        string
}

func loginID(l savedLogin) string {
	if l.ID != "" {
		return l.ID
	}
	sum := sha256.Sum256([]byte("magpie login\n" + l.Agent + "\n" + accountKey(l.User)))
	return hex.EncodeToString(sum[:8])
}

func sortLogins(ls []savedLogin) {
	sort.SliceStable(ls, func(i, j int) bool {
		if ls[i].Agent != ls[j].Agent {
			return ls[i].Agent < ls[j].Agent
		}
		if ls[i].Order != ls[j].Order {
			if ls[i].Order == 0 {
				return false
			}
			if ls[j].Order == 0 {
				return true
			}
			return ls[i].Order < ls[j].Order
		}
		return strings.ToLower(ls[i].User) < strings.ToLower(ls[j].User)
	})
}

func validLogins(b []byte) bool {
	var ls []savedLogin
	return json.Unmarshal(b, &ls) == nil
}

func offDue(l savedLogin, now time.Time) bool { return offDueAt(l.OffUntil, now) }

func offDueAt(until string, now time.Time) bool {
	if until == "" {
		return false
	}
	at, err := time.Parse(time.RFC3339, until)
	return err != nil || !now.Before(at)
}

func wakeDue(ls []savedLogin, now time.Time) ([]savedLogin, bool) {
	var out []savedLogin
	for i := range ls {
		if !offDue(ls[i], now) {
			continue
		}
		if out == nil {
			out = slices.Clone(ls)
		}
		if out[i].Paused {
			out[i].Paused = false
		} else {
			out[i].On = true
		}
		out[i].OffUntil = ""
	}
	if out == nil {
		return ls, false
	}
	return out, true
}

func normalModels(ms []string) []string {
	var out []string
	for _, m := range ms {
		if m = strings.TrimSpace(m); m != "" && !slices.Contains(out, m) {
			out = append(out, m)
		}
	}
	return out
}

func normalAccountModels(m map[string][]string) map[string][]string {
	var out map[string][]string
	for u, ms := range m {
		u, ms = accountKey(u), normalModels(ms)
		if u == "" || len(ms) == 0 {
			continue
		}
		if out == nil {
			out = map[string][]string{}
		}
		out[u] = ms
	}
	return out
}

func normalAccountModes(m map[string]string) map[string]string {
	var out map[string]string
	for u, v := range m {
		u = accountKey(u)
		v = strings.ToLower(strings.TrimSpace(v))
		if v == AccountModeDirect {
			v = AccountModeSwitch
		}
		if u == "" || (v != AccountModeProxy && v != AccountModeACP && v != AccountModeSwitch) {
			continue
		}
		if out == nil {
			out = map[string]string{}
		}
		out[u] = v
	}
	return out
}

func cleanAccountName(s string) string {
	s = strings.Map(func(r rune) rune {
		if unicode.IsControl(r) {
			return ' '
		}
		return r
	}, s)
	return strings.Join(strings.Fields(s), " ")
}

func normalAccountNames(m map[string]string) map[string]string {
	var out map[string]string
	for u, v := range m {
		u, v = accountKey(u), cleanAccountName(v)
		if u == "" || v == "" || utf8.RuneCountInString(v) > MaxAccountName {
			continue
		}
		if out == nil {
			out = map[string]string{}
		}
		out[u] = v
	}
	return out
}

func normalAccountWeights(m map[string]int) map[string]int {
	var out map[string]int
	for u, w := range m {
		u = accountKey(u)
		if u == "" || w <= 1 {
			continue
		}
		if out == nil {
			out = map[string]int{}
		}
		out[u] = min(w, MaxKeyWeight)
	}
	return out
}

func WindowCapID(name string) string { return strings.ToLower(strings.TrimSpace(name)) }

func normalAccountCaps(m map[string]int) map[string]int {
	var out map[string]int
	for u, c := range m {
		u = accountKey(u)
		if u == "" || c < MinCap || c > MaxCap {
			continue
		}
		if out == nil {
			out = map[string]int{}
		}
		out[u] = c
	}
	return out
}

func normalWindowCaps(m map[string]map[string]int) map[string]map[string]int {
	var out map[string]map[string]int
	for u, ws := range m {
		u = accountKey(u)
		for w, c := range ws {
			w = WindowCapID(w)
			if u == "" || w == "" || c < MinCap || c > 100 {
				continue
			}
			if out == nil {
				out = map[string]map[string]int{}
			}
			if out[u] == nil {
				out[u] = map[string]int{}
			}
			out[u][w] = c
		}
	}
	return out
}

func accountKey(user string) string { return strings.ToLower(strings.TrimSpace(user)) }

type sample struct {
	Before        []savedLogin
	After         string
	Names, Modes  map[string]string
	Models        map[string][]string
	Caps, Weights map[string]int
	Windows       map[string]map[string]int
}

func run(c sample) []any {
	expected, _ := wakeDue(c.Before, time.Unix(0, 0))
	for i := range expected {
		expected[i].ID = loginID(expected[i])
	}
	sortLogins(expected)
	b, err := os.ReadFile(c.After)
	var actual []savedLogin
	if err != nil || !validLogins(b) || json.Unmarshal(b, &actual) != nil || !reflect.DeepEqual(expected, actual) {
		panic("0.1.17 did not read back every saved field")
	}
	names := normalAccountNames(c.Names)
	modes := normalAccountModes(c.Modes)
	weights := normalAccountWeights(c.Weights)
	models := normalAccountModels(c.Models)
	caps := normalAccountCaps(c.Caps)
	windows := normalWindowCaps(c.Windows)
	var out []any
	for _, l := range expected {
		k := accountKey(l.User)
		label := names[k]
		if label == "" {
			label = l.User
		}
		mode := modes[k]
		if mode == "" {
			mode = "proxy"
		}
		out = append(out, []any{l.ID, l.User, l.On, l.Paused, l.OffUntil, l.Plan, l.Lapsed != "", label, max(1, weights[k]), models[k], caps[k], windows[k]["week"], mode})
	}
	return out
}

func main() {
	b, err := os.ReadFile(os.Args[1])
	var cases []sample
	if err != nil || json.Unmarshal(b, &cases) != nil {
		panic("bad fixture")
	}
	var results []any
	for _, c := range cases {
		results = append(results, run(c))
	}
	if json.NewEncoder(os.Stdout).Encode(results) != nil {
		panic("cannot write result")
	}
}
