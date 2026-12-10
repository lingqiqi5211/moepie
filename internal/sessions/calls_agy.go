package sessions

import (
	"bufio"
	"bytes"
	"encoding/json"
	"errors"
	"io"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"time"

	"github.com/yetone/magpie/internal/provider"
)

// Antigravity CLI's (agy's) calls (#2097, parkavenue9639: a call agy made
// without magpie was counted nowhere). Each conversation keeps a transcript
// of its steps in
// ~/.gemini/antigravity-cli/brain/<conversation id>/.system_generated/logs/transcript_full.jsonl,
// one JSON object a line. A model's step, as agy 1.2.16 writes it (tried in
// a sandbox against a fake Gemini endpoint):
//
//	{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE",
//	 "created_at":"2026-10-14T06:12:41Z","input_tokens":702,"cache_read_tokens":300,
//	 "output_tokens":9,"content":"…"}
//
// Those are the step's own counts: input_tokens is the prompt less what was
// read from the cache, and output_tokens holds the thoughts as well as the
// answer, as the gateway counts a Gemini reply. created_at is when the step
// began, to the second. A transcript an older agy wrote has the same lines
// without the token fields; they are left out, not counted as zero.
//
// The step names no model (a custom model's isn't anywhere in agy's files,
// and settings.json's is only the one picked now), nor the account, so the
// call is agy's with the model and provider unknown. A step agy sent through
// magpie is the gateway's to count: usage's matcher pairs it with the
// gateway's record by its tokens and time (agy sends no session header).

// AgyDir is agy's data folder, ~/.gemini/antigravity-cli.
func AgyDir() string {
	home, _ := os.UserHomeDir()
	return filepath.Join(home, ".gemini", "antigravity-cli")
}

// agyCallFiles are each conversation's transcript_full.jsonl across all
// discovered agy app-data folders (AgyDirs, including the default ACP server
// folder #8355), deduplicated by conversation id.
func agyCallFiles() []file {
	if !Reads("agy") {
		return nil
	}
	dirs := AgyDirs()
	if len(dirs) == 1 {
		return agyTranscripts(dirs[0])
	}
	var out []file
	seen := map[string]bool{}
	for _, dir := range dirs {
		for _, f := range agyTranscripts(dir) {
			if seen[f.key] {
				continue
			}
			seen[f.key] = true
			out = append(out, f)
		}
	}
	return out
}

type agyStep struct {
	Step      *int   `json:"step_index"`
	Source    string `json:"source"`
	CreatedAt string `json:"created_at"`
	Model     string `json:"model"`
	Input     *int   `json:"input_tokens"`
	CacheRead *int   `json:"cache_read_tokens"`
	Output    *int   `json:"output_tokens"`
}

var agyTokens = []byte(`"output_tokens"`)

// readAgyCalls reads a transcript whole: agy may write a step's line again
// as it finishes, and a step is counted once by its index.
func readAgyCalls(f file) (*callFile, bool) {
	r, err := os.Open(f.path)
	if err != nil {
		return &callFile{Path: f.path, Agent: "agy"}, false
	}
	defer r.Close()
	st := &callFile{Agent: "agy", Path: f.path, Session: strings.TrimPrefix(f.key, "agy:")}
	at := map[int]int{} // a step's index → its call in st.Calls
	br := bufio.NewReaderSize(r, scanBuffer(r, 0))
	for {
		b, err := br.ReadBytes('\n')
		if err != nil && (!errors.Is(err, io.EOF) || len(bytes.TrimSpace(b)) == 0) {
			break
		}
		b = bytes.TrimSpace(b)
		if len(b) > 0 && len(b) <= maxLine && bytes.Contains(b, agyTokens) {
			var s agyStep
			if json.Unmarshal(b, &s) == nil {
				if c, ok := agyCall(st, s); ok {
					if i, seen := at[*s.Step]; seen {
						st.Calls[i] = c
					} else {
						at[*s.Step] = len(st.Calls)
						st.Calls = append(st.Calls, c)
					}
				}
			}
		}
		if err != nil {
			break
		}
	}
	if len(st.Calls) > 0 {
		if timings, served := agyStepDB(f.path, st.Session); len(timings) > 0 || len(served) > 0 {
			for step, idx := range at {
				if tm, ok := timings[step]; ok {
					if tm[0] > 0 {
						st.Calls[idx].TTFT = tm[0]
					}
					if tm[1] > 0 {
						st.Calls[idx].Millis = tm[1]
					}
				}
				if srv := served[step]; srv != "" {
					srv = st.str(srv)
					if st.Calls[idx].Model != "" {
						st.Calls[idx].Requested = st.Calls[idx].Model
					} else {
						st.Calls[idx].Requested = srv
					}
					st.Calls[idx].Model = srv
				}
			}
		}
	}
	return st, true
}

// agyStepDB reads per-step (ttft_ms, duration_ms) from steps and per-step
// backend served model (gen_metadata f1.f19 keyed by last_step_index + 1)
// from agy's sibling conversations/<session>.db when present. Missing or
// unreadable databases or tables return nil quietly so transcript-only
// environments still work.
func agyStepDB(transcriptPath, session string) (map[int][2]int64, map[int]string) {
	if session == "" || !safeID.MatchString(session) {
		return nil, nil
	}
	// <dir>/brain/<session>/.system_generated/logs/transcript_full.jsonl -> <dir>/conversations/<session>.db
	base := filepath.Dir(filepath.Dir(filepath.Dir(filepath.Dir(filepath.Dir(transcriptPath)))))
	dbPath := filepath.Join(base, "conversations", session+".db")
	if _, err := os.Stat(dbPath); err != nil {
		return nil, nil
	}
	db, err := provider.OpenReadOnly(dbPath)
	if err != nil {
		return nil, nil
	}
	defer db.Close()
	var timings map[int][2]int64
	if rows, err := db.Query("SELECT idx, metadata FROM steps WHERE step_type = 15"); err == nil {
		timings = map[int][2]int64{}
		for rows.Next() {
			var idx int
			var meta []byte
			if rows.Scan(&idx, &meta) != nil || len(meta) == 0 {
				continue
			}
			ttft, dur := agyStepTiming(meta)
			if ttft > 0 || dur > 0 {
				timings[idx] = [2]int64{ttft, dur}
			}
		}
		rows.Close()
	}
	var served map[int]string
	if rows, err := db.Query("SELECT data FROM gen_metadata"); err == nil {
		served = map[int]string{}
		for rows.Next() {
			var data []byte
			if rows.Scan(&data) != nil || len(data) == 0 {
				continue
			}
			if step, model := agyGenModel(data); step >= 0 && model != "" {
				served[step] = model
			}
		}
		rows.Close()
	}
	return timings, served
}

// agyGenModel extracts the PLANNER_RESPONSE step index (last_step_index + 1)
// and the server-returned backend model (field 19, e.g. "gemini-4-neon") from
// a gen_metadata protobuf row's field 1 message.
func agyGenModel(buf []byte) (step int, model string) {
	step = -1
	var f1 []byte
	for i := 0; i < len(buf); {
		key, n := agyPBVarint(buf[i:])
		if n == 0 {
			break
		}
		i += n
		fn, wt := key>>3, key&7
		switch wt {
		case 0:
			_, vn := agyPBVarint(buf[i:])
			if vn == 0 {
				return -1, ""
			}
			i += vn
		case 1:
			i += 8
		case 5:
			i += 4
		case 2:
			ln, lnN := agyPBVarint(buf[i:])
			if lnN == 0 || i+lnN+int(ln) > len(buf) {
				return -1, ""
			}
			if fn == 1 {
				f1 = buf[i+lnN : i+lnN+int(ln)]
			}
			i += lnN + int(ln)
		default:
			return -1, ""
		}
	}
	if len(f1) == 0 {
		return -1, ""
	}
	for i := 0; i < len(f1); {
		key, n := agyPBVarint(f1[i:])
		if n == 0 {
			break
		}
		i += n
		fn, wt := key>>3, key&7
		switch wt {
		case 0:
			_, vn := agyPBVarint(f1[i:])
			if vn == 0 {
				return step, model
			}
			i += vn
		case 1:
			i += 8
		case 5:
			i += 4
		case 2:
			ln, lnN := agyPBVarint(f1[i:])
			if lnN == 0 || i+lnN+int(ln) > len(f1) {
				return step, model
			}
			sub := f1[i+lnN : i+lnN+int(ln)]
			i += lnN + int(ln)
			switch fn {
			case 19:
				model = strings.TrimSpace(string(sub))
			case 20:
				if k, v := agyPBMapEntry(sub); k == "last_step_index" {
					if idx, err := strconv.Atoi(strings.TrimSpace(v)); err == nil && idx >= 0 {
						step = idx + 1
					}
				}
			}
		default:
			return step, model
		}
	}
	return step, model
}

// agyPBMapEntry decodes a string→string protobuf map entry ({1: key, 2: val}).
func agyPBMapEntry(buf []byte) (k, v string) {
	for i := 0; i < len(buf); {
		key, n := agyPBVarint(buf[i:])
		if n == 0 {
			break
		}
		i += n
		fn, wt := key>>3, key&7
		switch wt {
		case 0:
			_, vn := agyPBVarint(buf[i:])
			if vn == 0 {
				return k, v
			}
			i += vn
		case 1:
			i += 8
		case 5:
			i += 4
		case 2:
			ln, lnN := agyPBVarint(buf[i:])
			if lnN == 0 || i+lnN+int(ln) > len(buf) {
				return k, v
			}
			sub := buf[i+lnN : i+lnN+int(ln)]
			i += lnN + int(ln)
			switch fn {
			case 1:
				k = string(sub)
			case 2:
				v = string(sub)
			}
		default:
			return k, v
		}
	}
	return k, v
}

// agyStepTiming extracts (ttft_ms, duration_ms) from a PLANNER_RESPONSE step's
// protobuf metadata: field 1 = created_at, field 6 = first token / viewable_at,
// field 7 = completed_at (google.protobuf.Timestamp {1: seconds, 2: nanos}).
func agyStepTiming(buf []byte) (ttftMs, durMs int64) {
	var t1, t6, t7 int64 // unix milliseconds
	for i := 0; i < len(buf); {
		key, n := agyPBVarint(buf[i:])
		if n == 0 {
			break
		}
		i += n
		fn, wt := key>>3, key&7
		switch wt {
		case 0:
			_, vn := agyPBVarint(buf[i:])
			if vn == 0 {
				return
			}
			i += vn
		case 1:
			i += 8
		case 5:
			i += 4
		case 2:
			ln, lnN := agyPBVarint(buf[i:])
			if lnN == 0 || i+lnN+int(ln) > len(buf) {
				return
			}
			sub := buf[i+lnN : i+lnN+int(ln)]
			i += lnN + int(ln)
			switch fn {
			case 1:
				t1 = agyPBTimestampMs(sub)
			case 6:
				t6 = agyPBTimestampMs(sub)
			case 7:
				t7 = agyPBTimestampMs(sub)
			}
		default:
			return
		}
	}
	if t1 > 0 && t7 > t1 {
		durMs = t7 - t1
		if t6 > t1 && t6 < t7 {
			ttftMs = t6 - t1
		}
	}
	return ttftMs, durMs
}

func agyPBTimestampMs(sub []byte) int64 {
	var sec, nanos uint64
	for i := 0; i < len(sub); {
		key, n := agyPBVarint(sub[i:])
		if n == 0 {
			return 0
		}
		i += n
		if key&7 != 0 {
			return 0
		}
		val, vn := agyPBVarint(sub[i:])
		if vn == 0 {
			return 0
		}
		i += vn
		switch key >> 3 {
		case 1:
			sec = val
		case 2:
			nanos = val
		}
	}
	if sec < 1_000_000_000 {
		return 0
	}
	return int64(sec)*1000 + int64(nanos)/1_000_000
}

func agyPBVarint(b []byte) (uint64, int) {
	var v uint64
	for i := 0; i < len(b) && i < 10; i++ {
		v |= uint64(b[i]&0x7f) << (7 * i)
		if b[i]&0x80 == 0 {
			return v, i + 1
		}
	}
	return 0, 0
}

// agyCall is a model's step as a call.
func agyCall(st *callFile, s agyStep) (Call, bool) {
	if s.Source != "MODEL" || s.Step == nil || s.Input == nil || s.Output == nil {
		return Call{}, false
	}
	t, err := time.Parse(time.RFC3339, s.CreatedAt)
	if err != nil {
		return Call{}, false
	}
	c := Call{Agent: "agy", Time: t, Session: st.Session, Model: st.str(strings.TrimSpace(s.Model)), Tokens: Tokens{Input: *s.Input, Output: *s.Output}}
	if s.CacheRead != nil {
		c.CacheRead = *s.CacheRead
	}
	if c.Tokens.zero() {
		return Call{}, false
	}
	c.Msg = st.str("agy:" + st.Session + ":" + strconv.Itoa(*s.Step))
	return c, true
}
