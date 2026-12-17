package sessions

import (
	"database/sql"
	"os"
	"path/filepath"
	"slices"
	"testing"
	"time"

	_ "modernc.org/sqlite"
)

// #2097 (parkavenue9639): Antigravity CLI's own calls reach the usage
// ledger. testdata/agy/brain holds three conversations: one agy 1.2.16
// wrote in a sandbox against a fake Gemini endpoint (three model steps,
// one with 40 thought tokens in its output, and a turn that failed to
// connect five times), one made of the lines the issue quotes, and one an
// older agy wrote, whose model step has no token fields.
func TestAgyCalls(t *testing.T) {
	claude, _ := setup(t)
	copyTree(t, "testdata/agy", filepath.Join(filepath.Dir(claude), "home", ".gemini", "antigravity-cli"))

	var got []Call
	for _, c := range Calls(time.Time{}) {
		if c.Agent == "agy" {
			got = append(got, c)
		}
	}
	slices.SortFunc(got, func(a, b Call) int { return a.Time.Compare(b.Time) })
	want := []struct {
		at      string
		session string
		tokens  Tokens
	}{
		{"2026-10-14T03:03:17Z", "2b0e6c1a-1d3e-4f6a-9a51-0f1c2d3e4f5a", Tokens{Input: 14559, Output: 2116}},
		{"2026-10-14T03:04:02Z", "2b0e6c1a-1d3e-4f6a-9a51-0f1c2d3e4f5a", Tokens{Input: 3013, CacheRead: 14973, Output: 1518}},
		{"2026-10-14T06:12:41Z", "8ac63d53-9162-4a29-af29-bda3428931ae", Tokens{Input: 702, CacheRead: 300, Output: 9}},
		{"2026-10-14T06:15:01Z", "8ac63d53-9162-4a29-af29-bda3428931ae", Tokens{Input: 701, CacheRead: 300, Output: 8}},
		{"2026-10-14T06:16:06Z", "8ac63d53-9162-4a29-af29-bda3428931ae", Tokens{Input: 701, CacheRead: 300, Output: 48}},
	}
	if len(got) != len(want) {
		t.Fatalf("want %d agy calls (none from the transcript without token fields), got %d: %+v", len(want), len(got), got)
	}
	for i, w := range want {
		c := got[i]
		at, _ := time.Parse(time.RFC3339, w.at)
		if !c.Time.Equal(at) || c.Session != w.session || c.Tokens != w.tokens {
			t.Errorf("call %d: %v %s %+v, want %s %s %+v", i, c.Time, c.Session, c.Tokens, w.at, w.session, w.tokens)
		}
		if c.Model != "" {
			t.Errorf("call %d names model %q, which agy's step doesn't", i, c.Model)
		}
		if c.Msg == "" {
			t.Errorf("call %d: no step id to count it once by", i)
		}
	}
}

func TestAgyCallsReadsModel(t *testing.T) {
	claude, _ := setup(t)
	p := filepath.Join(filepath.Dir(claude), "home", ".gemini", "antigravity-cli", "brain", "conv-model-1", ".system_generated", "logs", "transcript_full.jsonl")
	if err := os.MkdirAll(filepath.Dir(p), 0755); err != nil {
		t.Fatal(err)
	}
	line := `{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-11-29T06:00:00Z","model":"gemini-4-neon-high","input_tokens":1200,"cache_read_tokens":5000,"output_tokens":300,"content":"ok"}` + "\n"
	if err := os.WriteFile(p, []byte(line), 0644); err != nil {
		t.Fatal(err)
	}
	var got []Call
	for _, c := range Calls(time.Time{}) {
		if c.Agent == "agy" {
			got = append(got, c)
		}
	}
	if len(got) != 1 || got[0].Model != "gemini-4-neon-high" || got[0].Input != 1200 || got[0].Output != 300 || got[0].CacheRead != 5000 {
		t.Fatalf("got=%+v, want 1 agy call with model gemini-4-neon-high", got)
	}
}

func TestAgyStepTimingProtobuf(t *testing.T) {
	varint := func(v uint64) []byte {
		var b []byte
		for v >= 0x80 {
			b = append(b, byte(v)|0x80)
			v >>= 7
		}
		return append(b, byte(v))
	}
	tsField := func(fn uint64, sec, nanos uint64) []byte {
		sub := append(append([]byte{0x08}, varint(sec)...), append([]byte{0x10}, varint(nanos)...)...)
		out := varint(fn<<3 | 2)
		out = append(out, varint(uint64(len(sub)))...)
		return append(out, sub...)
	}
	var meta []byte
	meta = append(meta, tsField(1, 1795745036, 829000000)...) // created_at
	meta = append(meta, tsField(6, 1795745041, 346000000)...) // first token (+4517ms)
	meta = append(meta, tsField(7, 1795745044, 101000000)...) // completed_at (+7272ms)
	if got := stepTimesOf(meta); got != (stepTimes{ttft: 4517, millis: 7272}) {
		t.Fatalf("got %+v, want 4517 7272", got)
	}
}

func TestAgyCallsReadsGenMetadataServedModel(t *testing.T) {
	varint := func(v uint64) []byte {
		var b []byte
		for v >= 0x80 {
			b = append(b, byte(v)|0x80)
			v >>= 7
		}
		return append(b, byte(v))
	}
	lenField := func(fn uint64, sub []byte) []byte {
		out := varint(fn<<3 | 2)
		out = append(out, varint(uint64(len(sub)))...)
		return append(out, sub...)
	}
	mapEntry := func(k, v string) []byte {
		return append(lenField(1, []byte(k)), lenField(2, []byte(v))...)
	}
	// f1: {19: "gemini-4-neon", 20: {"last_step_index": "0"}} -> step 1
	f1 := append(lenField(19, []byte("gemini-4-neon")), lenField(20, mapEntry("last_step_index", "0"))...)
	genBlob := lenField(1, f1)
	if step, ok := agyGenStep(genBlob); !ok || step != 1 || agAppModel(genBlob) != "gemini-4-neon" {
		t.Fatalf("generator = (%d, %v, %q), want (1, true, gemini-4-neon)", step, ok, agAppModel(genBlob))
	}

	claude, _ := setup(t)
	base := filepath.Join(filepath.Dir(claude), "home", ".gemini", "antigravity-cli")
	sess := "conv-gen-1"
	p := filepath.Join(base, "brain", sess, ".system_generated", "logs", "transcript_full.jsonl")
	if err := os.MkdirAll(filepath.Dir(p), 0755); err != nil {
		t.Fatal(err)
	}
	line := `{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-11-30T06:00:00Z","model":"gemini-4-neon-high","input_tokens":1200,"cache_read_tokens":5000,"output_tokens":300,"content":"ok"}` + "\n"
	if err := os.WriteFile(p, []byte(line), 0644); err != nil {
		t.Fatal(err)
	}
	dbPath := filepath.Join(base, "conversations", sess+".db")
	if err := os.MkdirAll(filepath.Dir(dbPath), 0755); err != nil {
		t.Fatal(err)
	}
	db, err := sql.Open("sqlite", dbPath)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := db.Exec(`CREATE TABLE gen_metadata (idx INTEGER PRIMARY KEY, data BLOB, size INTEGER); INSERT INTO gen_metadata (idx, data, size) VALUES (1, ?, 0);`, genBlob); err != nil {
		db.Close()
		t.Fatal(err)
	}
	db.Close()

	var got []Call
	for _, c := range Calls(time.Time{}) {
		if c.Agent == "agy" && c.Session == sess {
			got = append(got, c)
		}
	}
	if len(got) != 1 || got[0].Requested != "gemini-4-neon-high" || got[0].Model != "gemini-4-neon" {
		t.Fatalf("got=%+v, want Requested=gemini-4-neon-high Model=gemini-4-neon", got)
	}
}
