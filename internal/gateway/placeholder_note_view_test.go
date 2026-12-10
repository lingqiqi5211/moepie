package gateway

import (
	"bytes"
	"encoding/json"
	"fmt"
	"runtime"
	"strings"
	"testing"

	"github.com/yetone/magpie/internal/provider"
)

func chatHistory(turns int) []byte {
	type fn struct {
		Name      string `json:"name"`
		Arguments string `json:"arguments"`
	}
	type tc struct {
		ID       string `json:"id"`
		Type     string `json:"type"`
		Function fn     `json:"function"`
	}
	type msg struct {
		Role       string `json:"role"`
		ToolCallID string `json:"tool_call_id,omitempty"`
		Content    string `json:"content"`
		ToolCalls  []tc   `json:"tool_calls,omitempty"`
	}
	msgs := make([]msg, 0, turns*3+1)
	msgs = append(msgs, msg{Role: "system", Content: strings.Repeat("Follow repository rules.\n", 80)})
	toolOut := strings.Repeat("line é sample output text for test\n", 40)
	for i := range turns {
		id := fmt.Sprintf("call_%d", i)
		msgs = append(msgs,
			msg{Role: "user", Content: fmt.Sprintf("turn %d", i)},
			msg{Role: "assistant", Content: "ok", ToolCalls: []tc{{ID: id, Type: "function", Function: fn{Name: "read", Arguments: `{}`}}}},
			msg{Role: "tool", ToolCallID: id, Content: toolOut},
		)
	}
	b, _ := json.Marshal(struct {
		Model    string `json:"model"`
		Messages []msg  `json:"messages"`
	}{Model: "m", Messages: msgs})
	return b
}

// maskedHistory is chatHistory(turns) with a placeholder first met in a
// tool's output late in the conversation, where a value masking finds
// halfway through a task lies.
func maskedHistory(turns int) []byte {
	body := chatHistory(turns)
	at := bytes.LastIndex(body, []byte(`"role":"tool"`))
	at += bytes.Index(body[at:], []byte(`line é`))
	return bytes.Join([][]byte{body[:at], []byte(`{{HOSTNAME_abcdefgh}} `), body[at:]}, nil)
}

// The note is spliced into a long masked conversation with one copy of
// it: the body is read where it lies, not copied whole to be looked at
// (three copies before, 11.8 GB in 2.5 h of a user's gateway).
func TestPlaceholderNoteCopiesTheBodyOnce(t *testing.T) {
	body := maskedHistory(200)
	out := withPlaceholderNote(provider.Chat, body)
	if len(out) <= len(body) || !bytes.Contains(out, []byte(placeholderNote)) {
		t.Fatalf("no note in a %d-byte masked body", len(body))
	}
	var before, after runtime.MemStats
	runtime.ReadMemStats(&before)
	const runs = 5
	for range runs {
		withPlaceholderNote(provider.Chat, body)
	}
	runtime.ReadMemStats(&after)
	if per := (after.TotalAlloc - before.TotalAlloc) / runs; per > uint64(len(body))*3/2 {
		t.Fatalf("a note on a %d-byte body allocated %d bytes", len(body), per)
	}
}

func BenchmarkPlaceholderNoteChat(b *testing.B) {
	body := maskedHistory(200)
	b.ReportAllocs()
	b.SetBytes(int64(len(body)))
	for b.Loop() {
		withPlaceholderNote(provider.Chat, body)
	}
}
