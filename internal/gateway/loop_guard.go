package gateway

import (
	"bytes"
	"encoding/json"
	"fmt"
	"hash/fnv"
	"sort"
	"strings"
	"unicode"
	"unicode/utf8"
)

// A model can fall into a loop it never leaves: DeepSeek's reasoning went
// on as "Now." "Writing." "Go." "Let me write." "OK." "Producing." … over
// and over, with a word or two changing between rounds, until the reply's
// token limit, and dsh and Pi waited on it the whole time (#1359,
// Moody-Sin). loopGuard reads the reply as the agent is sent it, in any of
// the protocols, and says when its reasoning or its text has become such a
// loop, for the gateway to end the reply with an error the agent can act
// on (holdWriter.cutLoop) rather than let it run on.
//
// The reply is cut into units, its lines and sentences. A loop is a long
// run of units that are nearly all the same few: of the last loopWindow
// units of reasoning, or of text, no more than loopDistinct different
// ones. Ordinary writing doesn't come near it, even when lines repeat:
// code, a table, a list or a log differs from line to line in its names,
// numbers and cells, and a unit with no word in it (a brace, a rule, a
// row of 0x00 or of numbers) isn't counted at all. The cycle need not be exact,
// as the reporter's wasn't ("Here." "Produce." one round, "Final." or
// "Producing." the next).
type loopGuard struct {
	pending  []byte // what came of an event not yet whole
	think    unitRun
	text     unitRun
	args     blankRun
	argLoop  *argRepeatRun
	argLoops map[int]*argRepeatRun // Chat Completions tool_calls[].index > 0
	// spoke: the reply has said something the agent acts on, a text or a
	// call, which a reply asked again would say twice
	spoke bool
}

const (
	// loopWindow is how many units of a channel are looked at: 256 of the
	// reporter's lines are about 600 tokens, a moment of a reply that runs
	// to its limit of tens of thousands.
	loopWindow     = 256
	loopWindowMask = loopWindow - 1
	// loopDistinct is the most different units the window may hold and
	// still be a loop: the reporter's has 9.
	loopDistinct = 24
	// unitMost is how long a unit grows without a break before it is
	// taken whole, and unitKept how much of it is told apart.
	unitMost = 4096
	unitKept = 256
	// pendingMost bounds an event that never ends, which isn't read.
	pendingMost = 1 << 20
)

var _ [loopWindow & (loopWindow - 1)]struct{}

// unitRun is one channel's units: its reasoning's, or its text's.
type unitRun struct {
	cur  strings.Builder // the unit being written
	stop bool            // cur ends in a sentence's stop: a space after it ends the unit
	// lettered: cur has a letter in it, for a stop after it to end a
	// sentence
	lettered bool
	ring     [loopWindow]uint64
	n        int // units seen
	counts   map[uint64]*unitCount
	// data tracks wordless units with digits (numbers, dates, prices) across
	// the last loopWindow units so markup written a tag a line isn't mistaken
	// for a loop of its tags.
	data unitData
	// runOn is how many units in a row were cut at unitMost, with no break
	// in them, as the same few words over and over (runOnWords)
	runOn int
}

type unitCount struct {
	n    int
	text string // as it was first written, for the error to quote
	at   int    // when it first came, to quote them in order
}

// loopTrip is what loopGuard found: which channel looped, and on what.
type loopTrip struct {
	reasoning bool
	// tool: a tool call's arguments fell into sustained non-whitespace
	// repetition (argRepeatRun)
	tool   bool
	units  []string // the different units, the most frequent first
	window int
	// runOn: the loop had no break in it, and units are its words and
	// window how many characters it ran to
	runOn bool
	cycle int // units in an exact repeating block, 0 for the other checks
	// blank: a tool call's arguments ran to window characters of blank
	// space in a row (blankRun)
	blank bool
}

// A model can also fall into blank space in a tool call's arguments:
// GPT on Codex, writing a JavaScript tool call of Pi's (codemode), wrote a
// few lines of code and then 2 to 3 million characters of spaces, tabs
// and newlines, over 6 to 10 minutes a call, until Pi gave up on it
// (我只会玩单机 on Discord). Arguments have no sentences for the units
// above, and blank space has no words, so nothing ended it. blankRun
// counts the blank characters in a row in what the calls' arguments say,
// in every protocol, and loopGuard ends the reply at argsBlankMost.
//
// argsBlankMost is far past anything a tool call writes: of the 1.34
// million tool calls in the Codex, Pi and Claude Code sessions on the
// owner's computer on 2026-12-12, the longest run of blank space in one's
// arguments was 189 characters. The reporter's ran at about 5,000 a
// second, so the reply is ended in seconds rather than minutes.
const argsBlankMost = 1 << 15

// blankRun is the blank space in a row in tool calls' arguments: a space,
// tab, newline or carriage return, and in arguments that are JSON text the
// escapes that are one (\n, \t, \r, \u0020), as a call's code is
// escaped into a JSON string there.
type blankRun struct {
	n   int  // blank characters in a row
	esc bool // the last character began an escape
	u   int  // hex digits of a \u escape read, 0 for none
	hex rune // their value so far
}

// add reads s, the next of a call's arguments, raw (a custom tool's
// input) or JSON text, and says whether the run has reached argsBlankMost.
func (r *blankRun) add(s string, js bool) bool {
	for i := 0; i < len(s); i++ {
		c := s[i]
		switch {
		case r.u > 0:
			v := hexDigit(c)
			if v < 0 {
				r.u, r.n = 0, 0
				continue
			}
			r.hex = r.hex<<4 | rune(v)
			if r.u++; r.u <= 4 {
				continue
			}
			r.u = 0
			switch r.hex {
			case ' ', '\t', '\n', '\r':
				r.n++
			default:
				r.n = 0
			}
		case r.esc:
			r.esc = false
			switch c {
			case 'n', 't', 'r':
				r.n++
			case 'u':
				r.u, r.hex = 1, 0
				continue
			default:
				r.n = 0
			}
		case js && c == '\\':
			r.esc = true
			continue
		case c == ' ' || c == '\t' || c == '\n' || c == '\r':
			r.n++
		default:
			r.n = 0
		}
		if r.n >= argsBlankMost {
			return true
		}
	}
	return false
}

func hexDigit(c byte) int {
	switch {
	case c >= '0' && c <= '9':
		return int(c - '0')
	case c >= 'a' && c <= 'f':
		return int(c-'a') + 10
	case c >= 'A' && c <= 'F':
		return int(c-'A') + 10
	}
	return -1
}

const (
	// Conservative thresholds for non-whitespace repetition in streamed
	// tool arguments (#10792): only exact case-sensitive repeating blocks
	// with words over a long span trip, leaving large code patches, tables,
	// hex/numeric dumps, and moderately repetitive fixtures alone.
	argCycleWindow   = 1024
	argCycleMask     = argCycleWindow - 1
	argCycleMinLines = 512
	argCycleMaxP     = 64
	argRepeatBytes   = 16384
	argRunOnUnits    = 4
)

var _ [argCycleWindow & (argCycleWindow - 1)]struct{}

// argRepeatRun watches streamed tool call arguments (raw custom tool input
// or JSON function arguments) for sustained exact non-whitespace repetition.
type argRepeatRun struct {
	cur   []byte
	esc   bool
	u     int
	hex   rune
	ring  [argCycleWindow]uint64
	lens  [argCycleWindow]int
	words [argCycleWindow]bool
	n     int
	runOn int
}

func (r *argRepeatRun) add(s string, js bool) (loopTrip, bool) {
	for i := range len(s) {
		c := s[i]
		switch {
		case r.u > 0:
			v := hexDigit(c)
			if v < 0 {
				r.u = 0
				if t, ok := r.pushByte(c); ok {
					return t, true
				}
				continue
			}
			r.hex = r.hex<<4 | rune(v)
			if r.u++; r.u <= 4 {
				continue
			}
			r.u = 0
			if t, ok := r.pushRune(r.hex); ok {
				return t, true
			}
		case r.esc:
			r.esc = false
			switch c {
			case 'n':
				if t, ok := r.endLine(false); ok {
					return t, true
				}
			case 'r':
			case 't':
				if t, ok := r.pushByte('\t'); ok {
					return t, true
				}
			case 'u':
				r.u, r.hex = 1, 0
			default:
				if t, ok := r.pushByte(c); ok {
					return t, true
				}
			}
		case js && c == '\\':
			r.esc = true
		case c == '\n':
			if t, ok := r.endLine(false); ok {
				return t, true
			}
		case c == '\r':
		default:
			if t, ok := r.pushByte(c); ok {
				return t, true
			}
		}
	}
	return loopTrip{}, false
}

func (r *argRepeatRun) pushByte(b byte) (loopTrip, bool) {
	r.cur = append(r.cur, b)
	if len(r.cur) >= unitMost {
		return r.cutRunOn()
	}
	return loopTrip{}, false
}

func (r *argRepeatRun) pushRune(c rune) (loopTrip, bool) {
	if c == '\n' {
		return r.endLine(false)
	}
	if c == '\r' {
		return loopTrip{}, false
	}
	r.cur = utf8.AppendRune(r.cur, c)
	if len(r.cur) >= unitMost {
		return r.cutRunOn()
	}
	return loopTrip{}, false
}

func (r *argRepeatRun) cutRunOn() (loopTrip, bool) {
	s := string(r.cur)
	if argHasWord(s) {
		if sample, ok := exactRunOn(s); ok {
			if r.runOn++; r.runOn >= argRunOnUnits {
				return loopTrip{tool: true, runOn: true, window: r.runOn * unitMost, units: sample}, true
			}
			return r.endLine(true)
		}
	}
	r.runOn = 0
	return r.endLine(true)
}

func (r *argRepeatRun) endLine(fromCap bool) (loopTrip, bool) {
	raw := r.cur
	if !fromCap {
		if len(raw) < unitMost/8 {
			r.runOn = 0
		} else if s := string(raw); !argHasWord(s) {
			r.runOn = 0
		} else if _, ok := exactRunOn(s); !ok {
			r.runOn = 0
		}
	}
	trimmed := bytes.TrimSpace(raw)
	if len(trimmed) == 0 {
		r.resetCur()
		return loopTrip{}, false
	}
	slot := r.n & argCycleMask
	r.ring[slot] = fnv64aBytes(trimmed)
	r.lens[slot] = len(trimmed)
	r.words[slot] = argHasWord(string(trimmed))
	r.n++
	r.resetCur()
	if r.n < argCycleMinLines {
		return loopTrip{}, false
	}
	last := (r.n - 1) & argCycleMask
	head, headLen := r.ring[last], r.lens[last]
	avail := min(r.n, argCycleWindow)
	maxP := min(argCycleMaxP, avail/8)
	for p := 1; p <= maxP; p++ {
		if r.ring[(last-p)&argCycleMask] != head || r.lens[(last-p)&argCycleMask] != headLen {
			continue
		}
		limit := avail - p
		match := 1
		for match < limit &&
			r.ring[(last-match)&argCycleMask] == r.ring[(last-match-p)&argCycleMask] &&
			r.lens[(last-match)&argCycleMask] == r.lens[(last-match-p)&argCycleMask] {
			match++
		}
		total := p + match
		if total < argCycleMinLines || total < 8*p {
			continue
		}
		bytesSum, wordCount := 0, 0
		for j := range total {
			idx := (last - j) & argCycleMask
			bytesSum += r.lens[idx]
			if r.words[idx] {
				wordCount++
			}
		}
		if wordCount >= total/2 && (bytesSum >= argRepeatBytes || total >= argCycleWindow) {
			return loopTrip{tool: true, window: total, cycle: p}, true
		}
	}
	return loopTrip{}, false
}

func (r *argRepeatRun) resetCur() {
	if cap(r.cur) > unitMost*2 {
		r.cur = nil
		return
	}
	r.cur = r.cur[:0]
}

// message is what the agent and the logs are told.
func (t loopTrip) message() string {
	if t.blank {
		return fmt.Sprintf(loopGuardSaid+": the model's tool call was stuck writing blank space, its last %d characters spaces, tabs and newlines and nothing else. Ask again, or set Settings › Models › Replies › Stop looping replies off",
			t.window)
	}
	what := "text"
	switch {
	case t.reasoning:
		what = "reasoning"
	case t.tool:
		what = "tool call"
	}
	quoted := make([]string, 0, 6)
	for i, u := range t.units {
		if i == 6 {
			quoted = append(quoted, "…")
			break
		}
		quoted = append(quoted, fmt.Sprintf("%q", u))
	}
	if t.cycle > 0 {
		return fmt.Sprintf(loopGuardSaid+": the model's %s was stuck in a loop, its last %d lines and sentences repeating the same block of %d, at least four times. Ask again, or set Settings › Models › Replies › Stop looping replies off",
			what, t.window, t.cycle)
	}
	if t.runOn {
		return fmt.Sprintf(loopGuardSaid+": the model's %s was stuck in a loop, its last %d characters the same over and over without a break (%s), and would have run on to its output limit. Ask again, or set Settings › Models › Replies › Stop looping replies off",
			what, t.window, strings.Join(quoted, " "))
	}
	return fmt.Sprintf(loopGuardSaid+": the model's %s was stuck in a loop, its last %d lines and sentences all among the same %d (%s), and would have run on to its output limit. Ask again, or set Settings › Models › Replies › Stop looping replies off",
		what, t.window, len(t.units), strings.Join(quoted, " "))
}

// loopGuardSaid begins what the loop guard tells the agent of a reply it
// ended: magpie's words, not a vendor's (magpieSaid).
const loopGuardSaid = "magpie ended this reply"

// feed reads b, the next of the reply as the agent is sent it.
func (g *loopGuard) feed(b []byte) (loopTrip, bool) {
	g.pending = append(g.pending, b...)
	for {
		end := eventEnd(g.pending)
		if end < 0 {
			break
		}
		ev := g.pending[:end]
		if (g.argLoop != nil || len(g.argLoops) > 0 || g.args.n > 0) && eventArgBoundary(ev) {
			g.resetArgs()
		}
		think, text, args, raw := eventSays(ev)
		g.pending = g.pending[end:]
		if args != "" {
			if g.args.add(args, !raw) {
				return loopTrip{blank: true, window: g.args.n}, true
			}
			if t, ok := g.addArgLoop(ev, args, raw); ok {
				return t, true
			}
		}
		if think != "" {
			if t, ok := g.think.add(think); ok {
				t.reasoning = true
				return t, true
			}
		}
		if !g.spoke {
			content, said, reasoning, _ := timingKind(ev)
			g.spoke = said || content && !reasoning
		}
		if text != "" {
			if t, ok := g.text.add(text); ok {
				return t, true
			}
		}
	}
	if len(g.pending) == 0 {
		g.pending = nil
	} else if len(g.pending) > pendingMost {
		g.pending = nil
	}
	return loopTrip{}, false
}

func (g *loopGuard) resetArgs() {
	g.args = blankRun{}
	g.argLoop = nil
	if len(g.argLoops) > 0 {
		clear(g.argLoops)
	}
}

func (g *loopGuard) argRun(idx int) *argRepeatRun {
	if idx <= 0 {
		if g.argLoop == nil {
			g.argLoop = &argRepeatRun{}
		}
		return g.argLoop
	}
	if g.argLoops == nil {
		g.argLoops = map[int]*argRepeatRun{}
	}
	r := g.argLoops[idx]
	if r == nil {
		r = &argRepeatRun{}
		g.argLoops[idx] = r
	}
	return r
}

// addArgLoop feeds streamed tool-call arguments into argRepeatRun, isolating
// parallel Chat Completions tool_calls[].index streams (#10808).
func (g *loopGuard) addArgLoop(ev []byte, args string, raw bool) (loopTrip, bool) {
	if !raw && bytes.Contains(ev, []byte(`"tool_calls"`)) {
		var trip loopTrip
		var tripped, handled bool
		if chatToolCallArgs(ev, func(idx int, piece string) bool {
			handled = true
			if t, ok := g.argRun(idx).add(piece, true); ok {
				trip, tripped = t, true
				return false
			}
			return true
		}) && handled {
			return trip, tripped
		}
	}
	return g.argRun(0).add(args, !raw)
}

// sseJSONData extracts the concatenated data lines of an SSE event when they
// form a JSON object.
func sseJSONData(ev []byte) []byte {
	var data []byte
	for _, ln := range bytes.Split(ev, []byte("\n")) {
		ln = bytes.TrimRight(ln, "\r")
		if bytes.HasPrefix(ln, []byte("data:")) {
			data = append(data, bytes.TrimSpace(ln[5:])...)
		}
	}
	if len(data) == 0 || data[0] != '{' {
		return nil
	}
	return data
}

// eventArgBoundary reports whether ev starts or ends an Anthropic content
// block or a Responses tool-call item so separate tool calls never share
// streamed argument state (#10808). Only top-level JSON "type" is checked,
// so literal marker text inside tool arguments cannot reset the guard.
func eventArgBoundary(ev []byte) bool {
	if !bytes.Contains(ev, []byte("content_block_")) && !bytes.Contains(ev, []byte("output_item.")) &&
		!bytes.Contains(ev, []byte("arguments.done")) && !bytes.Contains(ev, []byte("input.done")) {
		return false
	}
	data := sseJSONData(ev)
	if len(data) == 0 {
		return false
	}
	var v struct {
		Type string `json:"type"`
	}
	if json.Unmarshal(data, &v) != nil {
		return false
	}
	switch v.Type {
	case "content_block_start", "content_block_stop",
		"response.output_item.added", "response.output_item.done",
		"response.function_call_arguments.done", "response.custom_tool_call_input.done":
		return true
	}
	return false
}

// chatToolCallArgs visits each non-empty function.arguments piece in a Chat
// Completions SSE event along with its tool_calls[].index.
func chatToolCallArgs(ev []byte, fn func(idx int, args string) bool) bool {
	data := sseJSONData(ev)
	if len(data) == 0 {
		return false
	}
	var v struct {
		Choices []struct {
			Delta struct {
				ToolCalls []struct {
					Index    int `json:"index"`
					Function struct {
						Arguments string `json:"arguments"`
					} `json:"function"`
				} `json:"tool_calls"`
			} `json:"delta"`
		} `json:"choices"`
	}
	if json.Unmarshal(data, &v) != nil || len(v.Choices) == 0 {
		return false
	}
	for _, c := range v.Choices {
		for _, tc := range c.Delta.ToolCalls {
			if tc.Function.Arguments == "" {
				continue
			}
			if !fn(tc.Index, tc.Function.Arguments) {
				return true
			}
		}
	}
	return true
}

// eventWords is what one event of a reply says, in any protocol: its
// reasoning and its text. Calls, starts, stops and usage say nothing here.
func eventWords(ev []byte) (think, text string) {
	think, text, _, _ = eventSays(ev)
	return think, text
}

// eventSays is eventWords with what the event adds to a tool call's
// arguments too: JSON text, or a custom tool's input as written (raw).
// Gemini's calls come whole, never a piece at a time, and aren't read.
func eventSays(ev []byte) (think, text, args string, rawArgs bool) {
	if !bytes.Contains(ev, []byte(`delta`)) && !bytes.Contains(ev, []byte(`candidates`)) {
		return // most events that aren't content, without reading them
	}
	data := sseJSONData(ev)
	if len(data) == 0 {
		return
	}
	var v struct {
		Type    string          `json:"type"`
		Delta   json.RawMessage `json:"delta"`
		Choices []struct {
			Delta struct {
				Content          json.RawMessage `json:"content"`
				ReasoningContent json.RawMessage `json:"reasoning_content"`
				Reasoning        json.RawMessage `json:"reasoning"`
				ReasoningText    json.RawMessage `json:"reasoning_text"`
				ToolCalls        []struct {
					Function struct {
						Arguments json.RawMessage `json:"arguments"`
					} `json:"function"`
				} `json:"tool_calls"`
			} `json:"delta"`
		} `json:"choices"`
		Candidates []struct {
			Content struct {
				Parts []struct {
					Text    string `json:"text"`
					Thought bool   `json:"thought"`
				} `json:"parts"`
			} `json:"content"`
		} `json:"candidates"`
	}
	if json.Unmarshal(data, &v) != nil {
		return
	}
	str := func(raw json.RawMessage) string {
		var s string
		if len(raw) > 0 && raw[0] == '"' && json.Unmarshal(raw, &s) == nil {
			return s
		}
		return ""
	}
	switch v.Type {
	case "content_block_delta": // Anthropic
		var d struct {
			Type        string `json:"type"`
			Text        string `json:"text"`
			Thinking    string `json:"thinking"`
			PartialJSON string `json:"partial_json"`
		}
		if json.Unmarshal(v.Delta, &d) == nil {
			switch d.Type {
			case "text_delta":
				return "", d.Text, "", false
			case "thinking_delta":
				return d.Thinking, "", "", false
			case "input_json_delta":
				return "", "", d.PartialJSON, false
			}
		}
		return
	case "response.output_text.delta": // Responses
		return "", str(v.Delta), "", false
	case "response.reasoning_text.delta", "response.reasoning_summary_text.delta":
		return str(v.Delta), "", "", false
	case "response.function_call_arguments.delta":
		return "", "", str(v.Delta), false
	case "response.custom_tool_call_input.delta":
		return "", "", str(v.Delta), true
	case "":
	default:
		return
	}
	var th, tx, argBuf strings.Builder
	for _, c := range v.Choices { // Chat Completions
		th.WriteString(cmpStr(cmpStr(str(c.Delta.ReasoningContent), str(c.Delta.Reasoning)), str(c.Delta.ReasoningText)))
		tx.WriteString(str(c.Delta.Content))
		for _, tc := range c.Delta.ToolCalls {
			argBuf.WriteString(str(tc.Function.Arguments))
		}
	}
	for _, c := range v.Candidates { // Gemini
		for _, p := range c.Content.Parts {
			if p.Thought {
				th.WriteString(p.Text)
			} else {
				tx.WriteString(p.Text)
			}
		}
	}
	return th.String(), tx.String(), argBuf.String(), false
}

// cmpStr is the first of a and b that isn't empty: a Chat delta carries
// its reasoning in one field or the other, as the vendor names it.
func cmpStr(a, b string) string {
	if a != "" {
		return a
	}
	return b
}

// add reads s, the next of the channel.
func (r *unitRun) add(s string) (loopTrip, bool) {
	for _, c := range s {
		switch {
		case c == '\n':
			if t, ok := r.end(); ok {
				return t, true
			}
			continue
		case r.stop && unicode.IsSpace(c):
			if t, ok := r.end(); ok {
				return t, true
			}
			continue
		}
		r.cur.WriteRune(c)
		switch c {
		case '.', '!', '?':
			// a sentence's stop, not a list's number (1.) or a decimal
			r.stop = r.lettered
		case '。', '！', '？':
			if t, ok := r.end(); ok {
				return t, true
			}
			continue
		default:
			r.stop = false
			r.lettered = r.lettered || unicode.IsLetter(c)
		}
		if r.cur.Len() >= unitMost {
			// a unit this long has had no break: a loop with none in it
			// ("mcp mcp mcp …", #1489) is never 256 of them before the
			// reply's limit, so it is read on its own
			if words, ok := runOnWords(r.cur.String()); ok {
				if r.runOn++; r.runOn >= runOnUnits {
					return loopTrip{units: words, window: r.runOn * unitMost, runOn: true}, true
				}
			} else {
				r.runOn = 0
			}
			if t, ok := r.end(); ok {
				return t, true
			}
			continue
		}
	}
	return loopTrip{}, false
}

// end takes the unit written so far, and says whether the window has
// become a loop with it.
func (r *unitRun) end() (loopTrip, bool) {
	raw := r.cur.String()
	if r.cur.Len() < unitMost {
		// a break; a long unit before it that still runs on keeps the count
		// (a loop broken into lines longer than unitMost)
		if len(raw) < unitMost/8 {
			r.runOn = 0
		} else if _, ok := runOnWords(raw); !ok {
			r.runOn = 0
		}
	}
	r.cur.Reset()
	r.stop, r.lettered = false, false
	key, ok := unitKey(raw)
	r.data.add(raw, !ok && hasDigitString(raw))
	if !ok {
		return loopTrip{}, false
	}
	h := fnv.New64a()
	h.Write([]byte(key))
	sum := h.Sum64()
	if r.counts == nil {
		r.counts = map[uint64]*unitCount{}
	}
	slot := r.n % loopWindow
	if r.n >= loopWindow {
		old := r.ring[slot]
		if c := r.counts[old]; c != nil {
			if c.n--; c.n == 0 {
				delete(r.counts, old)
			}
		}
	}
	r.ring[slot] = sum
	c := r.counts[sum]
	if c == nil {
		text := strings.TrimSpace(raw)
		if utf8.RuneCountInString(text) > 40 {
			text = string([]rune(text)[:40]) + "…"
		}
		c = &unitCount{text: text, at: r.n}
		r.counts[sum] = c
	}
	c.n++
	r.n++
	if r.n < loopWindow || len(r.counts) > loopDistinct {
		return loopTrip{}, false
	}
	if r.data.distinct(loopDistinct - len(r.counts)) {
		// markup whose cells are numbers on lines of their own: the tags
		// repeat, the data between them doesn't (rgb_cn on X)
		return loopTrip{}, false
	}
	all := make([]*unitCount, 0, len(r.counts))
	for _, c := range r.counts {
		all = append(all, c)
	}
	sort.Slice(all, func(i, j int) bool {
		if all[i].n != all[j].n {
			return all[i].n > all[j].n
		}
		return all[i].at < all[j].at
	})
	t := loopTrip{window: loopWindow}
	for _, c := range all {
		t.units = append(t.units, c.text)
	}
	return t, true
}

// unitData tracks hashes of the last loopWindow non-empty units, marking
// those that carry no word but do carry a digit (numbers, dates, prices,
// hex) so markup written a tag a line isn't misread as a tag loop.
type unitData struct {
	ring [loopWindow]uint64
	data [loopWindow]bool
	n    int
}

func (d *unitData) add(raw string, isData bool) {
	s := strings.TrimSpace(raw)
	if len(s) == 0 {
		return
	}
	slot := d.n & loopWindowMask
	d.ring[slot] = fnv64aBytes([]byte(s))
	d.data[slot] = isData
	d.n++
}

// distinct says whether the last loopWindow units hold more than room
// different data units.
func (d *unitData) distinct(room int) bool {
	if room < 0 {
		return true
	}
	var seen [loopDistinct + 1]uint64
	k := 0
	for j := range min(d.n, loopWindow) {
		slot := (d.n - 1 - j) & loopWindowMask
		if !d.data[slot] {
			continue
		}
		h := d.ring[slot]
		i := 0
		for i < k && seen[i] != h {
			i++
		}
		if i < k {
			continue
		}
		if k >= room {
			return true
		}
		seen[k] = h
		k++
	}
	return false
}

func hasDigitString(s string) bool {
	for i := 0; i < len(s); {
		if c := s[i]; c < utf8.RuneSelf {
			if c >= '0' && c <= '9' {
				return true
			}
			i++
			continue
		}
		c, size := utf8.DecodeRuneInString(s[i:])
		if unicode.IsDigit(c) {
			return true
		}
		i += size
	}
	return false
}

func fnv64aBytes(b []byte) uint64 {
	const (
		offset64 = 14695981039346656037
		prime64  = 1099511628211
	)
	var h uint64 = offset64
	for _, c := range b {
		h ^= uint64(c)
		h *= prime64
	}
	return h
}

// minBytePeriod returns the smallest p >= 1 such that s[i] == s[i-p] for all
// p <= i < len(s), computed in O(len(s)) time via the KMP prefix function.
func minBytePeriod(s string) int {
	n := len(s)
	if n <= 1 {
		return n
	}
	var stack [unitMost + 8]uint16
	if n <= len(stack) {
		pi := stack[:n]
		j := 0
		for i := 1; i < n; i++ {
			b := s[i]
			for j > 0 && b != s[j] {
				j = int(pi[j-1])
			}
			if b == s[j] {
				j++
			}
			pi[i] = uint16(j)
		}
		return n - j
	}
	pi := make([]int, n)
	j := 0
	for i := 1; i < n; i++ {
		b := s[i]
		for j > 0 && b != s[j] {
			j = pi[j-1]
		}
		if b == s[j] {
			j++
		}
		pi[i] = j
	}
	return n - j
}

// runOnUnits is how many units cut at unitMost in a row, each the same
// few words over and over, are a loop: some 2,000 tokens of it.
const runOnUnits = 2

// exactRunOn reports whether s is a word-bearing exact byte-periodic
// repetition of at least four full rounds, returning a short sample.
func exactRunOn(s string) ([]string, bool) {
	if len(s) < 4 || !hasWord(s) {
		return nil, false
	}
	p := minBytePeriod(s)
	if 4*p > len(s) {
		return nil, false
	}
	start := 0
	for start < p && !utf8.RuneStart(s[start]) {
		start++
	}
	if p > 64 {
		// a long round: the start of one, which the error quotes
		round := []rune(strings.TrimSpace(s[start : start+p]))
		if len(round) > 40 {
			return []string{string(round[:40]) + "…"}, true
		}
		return []string{string(round)}, true
	}
	// a few rounds of it, which a word cut anywhere is whole in
	end := min(start+3*p, len(s))
	for end < len(s) && !utf8.RuneStart(s[end]) {
		end++
	}
	return []string{strings.TrimSpace(s[start:end])}, true
}

// runOnWords says whether s, written with no break, is the same few words
// over and over ("mcp mcp mcp …", #1489, or "mcpmcpmcp…"), or one round
// of a longer piece repeated exactly, and which. A long line of prose,
// code, JSON, base64 or a table row has many different words (its names,
// numbers and cells) or none.
func runOnWords(s string) ([]string, bool) {
	if !hasWord(s) {
		return nil, false
	}
	// one piece repeated, a word or a few with no space between
	if sample, ok := exactRunOn(s); ok {
		return sample, true
	}
	counts := map[string]int{}
	var order []string
	words := 0
	for _, w := range strings.FieldsFunc(strings.ToLower(s), func(c rune) bool {
		return !unicode.IsLetter(c) && !unicode.IsDigit(c) && c != '_'
	}) {
		words++
		if counts[w]++; counts[w] == 1 {
			order = append(order, w)
		}
		if len(counts) > runOnDistinct {
			return nil, false
		}
	}
	if words*32 < len(s) {
		return nil, false // a few long words: not read as a loop
	}
	sort.SliceStable(order, func(i, j int) bool { return counts[order[i]] > counts[order[j]] })
	return order, true
}

// runOnDistinct is the most different words a run-on loop has.
const runOnDistinct = 8

// unitKey is what tells a unit apart from others, and whether it counts:
// its words, without case or its closing stop. A unit with no word in it
// — a brace, a rule, box drawing, a row of numbers or hex — is no
// sentence, and is left out.
func unitKey(raw string) (string, bool) {
	s := strings.TrimSpace(raw)
	s = strings.TrimRightFunc(s, func(c rune) bool {
		return strings.ContainsRune(".!?。！？,，;；:：…", c) || unicode.IsSpace(c)
	})
	if !hasWord(s) {
		return "", false
	}
	s = strings.ToLower(s)
	if len(s) > unitKept {
		s = s[:unitKept]
	}
	return s, true
}

// argHasWord says whether s contains a real word for tool-argument loop
// detection: either a non-ASCII letter or an ASCII word of at least two
// letters with no digits. Single-letter escapes like repeated `\n` or
// delimiter runs return false.
func argHasWord(s string) bool {
	letters, digits := 0, false
	for i := 0; i < len(s); {
		b := s[i]
		if b < utf8.RuneSelf {
			i++
			if (b >= 'a' && b <= 'z') || (b >= 'A' && b <= 'Z') {
				letters++
				continue
			}
			if b >= '0' && b <= '9' {
				digits = true
				continue
			}
			if b == '_' {
				continue
			}
			if letters >= 2 && !digits {
				return true
			}
			letters, digits = 0, false
			continue
		}
		c, size := utf8.DecodeRuneInString(s[i:])
		i += size
		if unicode.IsLetter(c) {
			letters += 2
			continue
		}
		if unicode.IsDigit(c) {
			digits = true
			continue
		}
		if letters >= 2 && !digits {
			return true
		}
		letters, digits = 0, false
	}
	return letters >= 2 && !digits
}

// hasWord says whether s has a word in it: a run of letters with no digit
// in it (Now, Writing, 好), not 0x00, v2 or a hash.
func hasWord(s string) bool {
	letters, digits := false, false
	for _, c := range s + " " {
		if unicode.IsLetter(c) || unicode.IsDigit(c) || c == '_' {
			letters = letters || unicode.IsLetter(c)
			digits = digits || unicode.IsDigit(c)
			continue
		}
		if letters && !digits {
			return true
		}
		letters, digits = false, false
	}
	return false
}
