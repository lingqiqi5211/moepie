package redact

import (
	"bytes"
	"encoding/json"
	"strings"
	"testing"
)

// A value originally matched by a user's own rule (ByYours) retains its origin
// when replayed via ByKnown or after a sent-file disk round-trip, so built-in
// exemptions (noDocLinks, noCharClasses, noAnchors) never drop it.
func TestYoursOriginSurvivesKnownAndSentReplay(t *testing.T) {
	Forget()
	defer Forget()

	for _, c := range []struct {
		name  string
		rule  Rule
		first string
		next  string
		want  string
	}{
		{
			name:  "char class",
			rule:  Rule{Kind: "SECRET", Regex: `(\[A-Za-z0-9\]\{12\})`},
			first: "custom pattern [A-Za-z0-9]{12} here",
			next:  "replayed [A-Za-z0-9]{12} without rule",
			want:  "[A-Za-z0-9]{12}",
		},
		{
			name:  "doc link",
			rule:  Rule{Kind: "SECRET", Regex: `(doccnAbCdEfGh123456)`},
			first: "token doccnAbCdEfGh123456 here",
			next:  "see https://example.feishu.cn/docx/doccnAbCdEfGh123456 now",
			want:  "doccnAbCdEfGh123456",
		},
		{
			name:  "yaml anchor",
			rule:  Rule{Kind: "SECRET", Regex: `(sec_anchor_val99)`},
			first: "secret sec_anchor_val99 here",
			next:  "a: &sec_anchor_val99 x\nb: *sec_anchor_val99\n",
			want:  "sec_anchor_val99",
		},
	} {
		t.Run(c.name, func(t *testing.T) {
			Forget()
			// Turn 1: matched by the user's own rule.
			out1, n1 := Mask(c.first, Options{Secrets: true, Rules: []Rule{c.rule}})
			if n1 == 0 || strings.Contains(out1, c.want) {
				t.Fatalf("turn 1: n=%d out=%q", n1, out1)
			}
			// Turn 2: custom rule removed; replayed via ByKnown with origin=ByYours.
			out2, n2 := Mask(c.next, Options{Secrets: true})
			if n2 == 0 || strings.Contains(out2, c.want) {
				t.Fatalf("turn 2 (ByKnown replay): n=%d out=%q", n2, out2)
			}
			// Disk round-trip of sentPlace preserves origin=ByYours.
			origSpans := []span{{start: 0, end: len(c.want), kind: "SECRET", by: ByKnown, origin: ByYours}}
			raw := encodeSent(map[sentKey][]span{{1}: origSpans})
			got, err := decodeSpans(raw)
			if err != nil {
				t.Fatalf("decodeSpans: %v", err)
			}
			if sp := got[sentKey{1}]; len(sp) != 1 || !sp[0].yours() || sp[0].origin != ByYours {
				t.Fatalf("round-trip span = %+v, want origin=%q", sp, ByYours)
			}
		})
	}
}

// When a structured tool argument matches namedSecret, Warn or wildcard Allow
// on SECRET must still scan, mask, and report inner independent secrets (such
// as an API_KEY or Block-action secret), while exact whole-value Allow still
// lets the whole value go when no Words match.
func TestNamedSecretWarnAndWildcardAllowMaskInnerSecrets(t *testing.T) {
	Forget()
	defer Forget()

	const apiKey = "sk-proj-Al1oWq8Wm3Rt6YxN2vLpZk4Hs7Dc"
	const val = "deploy." + apiKey

	for _, field := range []string{"password", "api_key"} {
		body := []byte(`{"messages":[{"role":"assistant","content":[{"type":"tool_use","id":"t1","name":"login","input":{"` + field + `":"` + val + `"}}]}]}`)

		t.Run(field+"/warn-masks-inner-and-reports-block", func(t *testing.T) {
			Forget()
			var hits []Hit
			out, n := MaskJSON(body, Options{
				Secrets: true,
				Actions: map[string]string{"SECRET": Warn, "API_KEY": Block},
				Seen:    func(h Hit) { hits = append(hits, h) },
			})
			if n != 1 || strings.Contains(string(out), apiKey) {
				t.Fatalf("inner API_KEY not masked: n=%d out=%s", n, out)
			}
			if !strings.Contains(string(out), "deploy.{{API_KEY_") {
				t.Fatalf("expected outer prefix preserved and inner API_KEY masked: %s", out)
			}
			var sawWarn, sawBlock bool
			for _, h := range hits {
				if h.Kind == "SECRET" && h.Action == Warn {
					sawWarn = true
				}
				if h.Kind == "API_KEY" && h.Action == Block {
					sawBlock = true
				}
			}
			if !sawWarn || !sawBlock {
				t.Fatalf("hits = %+v, want both SECRET(Warn) and API_KEY(Block)", hits)
			}
		})

		t.Run(field+"/wildcard-allow-masks-inner-key", func(t *testing.T) {
			Forget()
			var hits []Hit
			out, n := MaskJSON(body, Options{
				Secrets: true,
				Allow:   []string{"deploy*"},
				Actions: map[string]string{"API_KEY": Block},
				Seen:    func(h Hit) { hits = append(hits, h) },
			})
			if n != 1 || strings.Contains(string(out), apiKey) {
				t.Fatalf("wildcard Allow hid inner API_KEY: n=%d out=%s", n, out)
			}
			if len(hits) != 1 || hits[0].Kind != "API_KEY" || hits[0].Action != Block {
				t.Fatalf("hits = %+v, want single API_KEY(Block)", hits)
			}
		})

		t.Run(field+"/exact-allow-permits-whole-value", func(t *testing.T) {
			Forget()
			var hits []Hit
			out, n := MaskJSON(body, Options{
				Secrets: true,
				Allow:   []string{val},
				Seen:    func(h Hit) { hits = append(hits, h) },
			})
			if n != 0 || !strings.Contains(string(out), val) || len(hits) != 0 {
				t.Fatalf("exact Allow failed: n=%d hits=%+v out=%s", n, hits, out)
			}
		})
	}
}

// ScrubHeader uses SecretHeader (not SecretName), so credential headers such as
// X-Resume-Token, X-Sync-Token, X-Client-Key, X-Request-Signature and X-Auth
// are scrubbed whole, while JSON/query cursor fields remain exempt in SecretName.
func TestScrubHeaderUsesSecretHeader(t *testing.T) {
	for _, hdr := range []string{
		"X-Resume-Token",
		"X-Sync-Token",
		"X-Client-Key",
		"X-Request-Signature",
		"X-Auth",
	} {
		if got := ScrubHeader(hdr, "opaque-session-value-123"); got != Scrubbed {
			t.Errorf("ScrubHeader(%q, ...) = %q, want %q", hdr, got, Scrubbed)
		}
	}
	for _, hdr := range []string{"Idempotency-Key", "X-Max-Tokens"} {
		if got := ScrubHeader(hdr, "plain-42"); got != "plain-42" {
			t.Errorf("ScrubHeader(%q, \"plain-42\") = %q, want unchanged", hdr, got)
		}
	}
	if SecretName("resume_token") || SecretName("sync_token") {
		t.Error("SecretName should keep cursor token fields unflagged for JSON/query params")
	}
}

// Empty JSON object keys must never alias the root document or top-level paths
// like messages.0, and negative or out-of-range indices must never panic in
// cleanPass.keep.
func TestEmptyJSONKeyNoPathAliasing(t *testing.T) {
	Forget()
	defer Forget()

	const secret = "sk-proj-0000001AbCdEfGhIjKlMnOp07919"
	opts := Options{Secrets: true, Personal: true}

	// 1. Root empty key with thoughtSignature must only seal "", NOT the root object.
	body1 := []byte(`{"":{"thoughtSignature":"sig123","text":"keep alice@acme-corp.io"},"messages":[{"role":"user","content":"key ` + secret + `"}]}`)
	out1, n1 := MaskJSON(body1, opts)
	if n1 == 0 || bytes.Contains(out1, []byte(secret)) {
		t.Fatalf("empty root key aliased root as signed: n=%d out=%s", n1, out1)
	}
	if !bytes.Contains(out1, []byte("keep alice@acme-corp.io")) {
		t.Fatalf("sealed empty-key object should stay intact: %s", out1)
	}

	// 2. Nested {"":{"messages":{"0":...}}} must not alias top-level messages.0.
	body2 := []byte(`{"":{"messages":{"0":{"thoughtSignature":"sig123","text":"inner"}}},"messages":[{"role":"user","content":"key ` + secret + `"}]}`)
	out2, n2 := MaskJSON(body2, opts)
	if n2 == 0 || bytes.Contains(out2, []byte(secret)) {
		t.Fatalf("nested empty key aliased messages.0: n=%d out=%s", n2, out2)
	}
}

func TestCleanMemoNegativeIndexNoPanic(t *testing.T) {
	holdClean(t)
	o := cleanOptions()

	// Large body with negative string key under object-valued messages.
	pad := strings.Repeat("plain words ", cleanMin/10)
	bodyObj := []byte(`{"messages":{"-1":{"thoughtSignature":"sig123","text":"` + pad + `"}},"system":"ok"}`)
	if !json.Valid(bodyObj) {
		t.Fatal("invalid json")
	}
	out, _ := MaskJSON(bodyObj, o)
	if len(out) == 0 {
		t.Fatal("empty output")
	}

	// Directly exercise cleanPass.keep with negative, out-of-range, and root paths.
	bodyList := longTalk(10)
	p := cleanOf(bodyList, &o)
	if p == nil {
		t.Fatal("cleanOf returned nil")
	}
	for _, bad := range [][]string{
		{".messages.-1"},
		{".messages.9999"},
		{""},
	} {
		resetClean()
		p2 := cleanOf(bodyList, &o)
		p2.keep(bad)
		cleanMemo.Lock()
		n := len(cleanMemo.cur)
		cleanMemo.Unlock()
		if n != 0 {
			t.Errorf("bad signed paths %q cached %d parts, want 0", bad, n)
		}
	}
}

// sentKnown cache keys include MinScore so raising or lowering MinScore on
// identical text on the same route never returns stale cached hits or misses.
func TestSentKnownKeyRespectsMinScore(t *testing.T) {
	Forget()
	defer Forget()

	const tok = "ModelOnlyToken99"
	const text = "value is " + tok + " here"
	// Seed tok as a model-only known value with score 0.7.
	placeholder("SECRET", tok)
	noteScores(tok, []span{{start: 0, end: len(tok), kind: "SECRET", by: ByModel, score: 0.7}})

	// High threshold (0.9): should NOT mask, and caches a sentKnown miss under 0.9.
	hi, nHi := Mask(text, Options{Secrets: true, Route: "score-route", MinScore: 0.9})
	if nHi != 0 || !strings.Contains(hi, tok) {
		t.Fatalf("MinScore=0.9: n=%d out=%q, want unmasked", nHi, hi)
	}
	// Lower threshold (0.5) on the SAME route and text: MUST mask (must not reuse 0.9 miss).
	lo, nLo := Mask(text, Options{Secrets: true, Route: "score-route", MinScore: 0.5})
	if nLo != 1 || strings.Contains(lo, tok) {
		t.Fatalf("MinScore=0.5 after 0.9: n=%d out=%q, want masked", nLo, lo)
	}
	// Raising back to 0.9: MUST NOT reuse 0.5 hit.
	hi2, nHi2 := Mask(text, Options{Secrets: true, Route: "score-route", MinScore: 0.9})
	if nHi2 != 0 || !strings.Contains(hi2, tok) {
		t.Fatalf("MinScore=0.9 after 0.5: n=%d out=%q, want unmasked", nHi2, hi2)
	}
}

// Unicode-escaped "redacted_thinking" (e.g. "redacted\u005fthinking") must
// protect sibling content in an assistant turn identically to the literal string.
func TestUnicodeEscapedRedactedThinkingSignsTurn(t *testing.T) {
	Forget()
	defer Forget()

	const email = "rina.k@acme-labs.io"
	const text = `{"type":"text","text":"write to ` + email + `"}`
	o := Options{Secrets: true, Personal: true}

	for _, block := range []string{
		`{"type":"redacted_thinking","data":"EmwKAhgB"}`,
		`{"type":"redacted\u005fthinking","data":"EmwKAhgB"}`,
		`{"\u0074ype":"\u0072edacted\u005fthinking","\u0064ata":"EmwKAhgB"}`,
	} {
		body := `{"messages":[{"role":"assistant","content":[` + block + `,` + text + `]}]}`
		if out, n := MaskJSON([]byte(body), o); n != 0 || string(out) != body {
			t.Errorf("block %s rewrote signed turn: n=%d out=%s", block, n, out)
		}
	}
	// Empty data on escaped redacted_thinking is NOT sealed.
	empty := `{"messages":[{"role":"assistant","content":[{"type":"redacted\u005fthinking","data":""},` + text + `]}]}`
	if out, n := MaskJSON([]byte(empty), o); n == 0 || strings.Contains(string(out), email) {
		t.Errorf("empty-data escaped redacted_thinking left email unmasked: n=%d out=%s", n, out)
	}
}
