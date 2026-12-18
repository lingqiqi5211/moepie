package provider

import (
	"testing"
	"unsafe"
)

// TestAliasOwnsLentModel is per-hap-s's case from #10533: usage hands the
// alias a model name lent over a decode buffer that the next row reuses. The
// memo must keep its own copy, or the reused bytes rewrite a key already
// hashed into its sync.Map (HashTrieMap "ran out of hash bits" at startup)
// and change an answer handed out before.
func TestAliasOwnsLentModel(t *testing.T) {
	{
		f := usageAliasOf(map[string]string{"old": "new"})
		buf := []byte("model-a")
		got := f(unsafe.String(&buf[0], len(buf)))
		copy(buf, "model-b")
		if got != "model-a" {
			t.Errorf("retained the lent bytes: got %q", got)
		}
		if again := f("model-a"); again != "model-a" {
			t.Errorf("memo key rewritten: model-a now maps to %q", again)
		}
		if b := f("model-b"); b != "model-b" {
			t.Errorf("model-b maps to %q", b)
		}
	}
}
