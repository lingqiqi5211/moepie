package redact

import (
	"bytes"
	"context"
	"crypto/hmac"
	"crypto/sha256"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync/atomic"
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
		p2.keep(bad, &o)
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

// legacyOriginMainSentKey reproduces the exact origin/main sentKey HMAC for
// sentKnown (empty Kinds, no MinScore field).
func legacyOriginMainSentKey(mac []byte, s string, what byte, route string, secrets, personal bool) sentKey {
	h := hmac.New(sha256.New, mac)
	fmt.Fprintf(h, "%d\x00%q\x00%t\x00%t\x00\x00", what, route, secrets, personal)
	h.Write([]byte(s))
	return sentKey(h.Sum(nil)[:16])
}

// Upgrading from origin/main must keep hitting on-disk redact-sent entries
// written under the legacy sentKnown header (empty hit, non-empty hit, and
// short-password signed-turn recovery), while still keeping distinct non-zero
// MinScore values strictly isolated.
func TestLegacySentKnownUpgradeCompatibility(t *testing.T) {
	dir := t.TempDir()
	mu.Lock()
	oldKey, oldPath := keyOf, keyPath
	mu.Unlock()
	t.Cleanup(func() {
		FlushSent()
		SetSentPath("")
		Forget()
		mu.Lock()
		keyOf, keyPath = oldKey, oldPath
		mu.Unlock()
	})
	restartRedact(t, dir)
	curKey := slices.Clone(key())

	reloadSent := func(entries map[sentKey][]span) {
		t.Helper()
		FlushSent()
		SetSentPath("")
		Forget()
		mu.Lock()
		keyOf, keyPath = nil, filepath.Join(dir, "redact.key")
		mu.Unlock()
		if err := os.WriteFile(filepath.Join(dir, "redact-sent"), encodeSent(entries), 0o600); err != nil {
			t.Fatal(err)
		}
		SetSentPath(filepath.Join(dir, "redact-sent"))
	}

	// Verify legacy key encoding matches origin/main byte-for-byte and differs from current.
	const probe = "legacy header compatibility probe text"
	probeOpts := Options{Secrets: true, Route: "legacy-up"}
	wantLegacy := legacyOriginMainSentKey(curKey, probe, sentKnown, "legacy-up", true, false)
	if got := sentKeyFor(curKey, probe, sentKnown, probeOpts, true); got != wantLegacy {
		t.Fatalf("legacy sentKey mismatch: got %x, want %x", got, wantLegacy)
	}
	if cur := sentKeyFor(curKey, probe, sentKnown, probeOpts, false); cur == wantLegacy {
		t.Fatal("current sentKey should differ from legacy origin/main sentKey")
	}

	// 1. Legacy empty sentKnown record: a secret discovered later must not
	// retroactively rewrite text that went out unmasked before the upgrade.
	const emptySecret = "LegacyEmptySecret99"
	const emptyText = "deployment notes mention " + emptySecret + " from earlier"
	reloadSent(map[sentKey][]span{
		legacyOriginMainSentKey(curKey, emptyText, sentKnown, "legacy-up", true, false): nil,
	})
	placeholder("SECRET", emptySecret)
	if out, n := Mask(emptyText, Options{Secrets: true, Route: "legacy-up"}); n != 0 || out != emptyText {
		t.Fatalf("legacy empty sentKnown miss: n=%d out=%q, want unchanged %q", n, out, emptyText)
	}

	// 2. Legacy non-empty sentKnown record: must replay the recorded span even
	// when memory has no known values after restart.
	const hitSecret = "LegacyMaskedVal88"
	const hitText = "earlier text carried " + hitSecret + " masked"
	a := strings.Index(hitText, hitSecret)
	reloadSent(map[sentKey][]span{
		legacyOriginMainSentKey(curKey, hitText, sentKnown, "legacy-up", true, false): {
			{start: a, end: a + len(hitSecret), kind: "SECRET", by: ByKnown},
		},
	})
	if out, n := Mask(hitText, Options{Secrets: true, Route: "legacy-up"}); n != 1 || strings.Contains(out, hitSecret) || !strings.Contains(out, "{{SECRET_") {
		t.Fatalf("legacy non-empty sentKnown miss: n=%d out=%q", n, out)
	}

	// 3. Legacy short-password signed-turn recovery (asSentBefore + maskSignedAsBefore).
	p := tag("PASSWORD", "pass")
	asAgent := "I will sign in as demo with pass and list the tables."
	vendor := strings.Replace(asAgent, "pass", p, 1)
	reloadSent(map[sentKey][]span{
		legacyOriginMainSentKey(curKey, vendor, sentKnown, "legacy-bridge", true, false): nil,
	})
	o := Options{Secrets: true, Personal: true, Route: "legacy-bridge"}
	user := map[string]any{"role": "user", "content": "connect to " + iryssssURL + " and list the tables"}
	turn := map[string]any{"role": "assistant", "content": []any{
		map[string]any{"type": "thinking", "thinking": asAgent, "signature": "Eq1sig"},
		map[string]any{"type": "text", "text": "Listing them."},
	}}
	next := map[string]any{"role": "user", "content": "go on"}
	outSigned, _ := MaskJSON(signedBody(t, user, turn, next), o)
	if !strings.Contains(string(outSigned), jsonText(vendor)) {
		t.Fatalf("legacy signed turn recovery failed: want %q in %s", vendor, outSigned)
	}

	// 4. Non-zero MinScore thresholds must NOT fall back to legacy records or
	// share cached entries with one another.
	const scoreTok = "LegacyModelTok77"
	const scoreText = "note about " + scoreTok + " here"
	reloadSent(map[sentKey][]span{
		legacyOriginMainSentKey(curKey, scoreText, sentKnown, "legacy-score", true, false): nil,
	})
	placeholder("SECRET", scoreTok)
	noteScores(scoreTok, []span{{start: 0, end: len(scoreTok), kind: "SECRET", by: ByModel, score: 0.7}})

	if out, n := Mask(scoreText, Options{Secrets: true, Route: "legacy-score", MinScore: 0.5}); n != 1 || strings.Contains(out, scoreTok) {
		t.Fatalf("MinScore=0.5 reused legacy empty entry: n=%d out=%q", n, out)
	}
	if out, n := Mask(scoreText, Options{Secrets: true, Route: "legacy-score", MinScore: 0.9}); n != 0 || !strings.Contains(out, scoreTok) {
		t.Fatalf("MinScore=0.9 reused 0.5 hit: n=%d out=%q", n, out)
	}
	if out, n := Mask(scoreText, Options{Secrets: true, Route: "legacy-score", MinScore: 0}); n != 0 || !strings.Contains(out, scoreTok) {
		t.Fatalf("MinScore=0 should still hit legacy empty entry: n=%d out=%q", n, out)
	}

	// 5. With a local model enabled (non-zero MinScore such as AstrLink Guard's
	// 0.8), a legacy non-empty sentKnown record persisted by origin/main must
	// still mask the password after restart when memory is empty, while a
	// legacy empty record must NOT suppress a new hit at MinScore=0.8.
	const guardSecret = "Xy7knownAcross42"
	const guardText = "ordinary message mentioning " + guardSecret + " from before upgrade"
	ga := strings.Index(guardText, guardSecret)
	reloadSent(map[sentKey][]span{
		legacyOriginMainSentKey(curKey, guardText, sentKnown, "legacy-guard", true, true): {
			{start: ga, end: ga + len(guardSecret), kind: "SECRET", by: ByKnown},
		},
	})
	if out, n := Mask(guardText, Options{Secrets: true, Personal: true, Route: "legacy-guard", MinScore: 0.8}); n != 1 || strings.Contains(out, guardSecret) || !strings.Contains(out, "{{SECRET_") {
		t.Fatalf("MinScore=0.8 missed legacy non-empty sentKnown record: n=%d out=%q", n, out)
	}

	reloadSent(map[sentKey][]span{
		legacyOriginMainSentKey(curKey, guardText, sentKnown, "legacy-guard-empty", true, true): nil,
	})
	placeholder("SECRET", guardSecret)
	if out, n := Mask(guardText, Options{Secrets: true, Personal: true, Route: "legacy-guard-empty", MinScore: 0.8}); n != 1 || strings.Contains(out, guardSecret) || !strings.Contains(out, "{{SECRET_") {
		t.Fatalf("MinScore=0.8 let legacy empty sentKnown suppress new hit: n=%d out=%q", n, out)
	}

	// 6. When MinScore > 0 hits a non-empty legacy sentKnown record (secret A),
	// non-overlapping spans newly matched at the current threshold (secret B)
	// must be merged in and persisted together under the migrated current key.
	const legacyA = "LegacyKnownValA11"
	const freshB = "FreshKnownValB22"
	const mergeText = "combine " + legacyA + " with " + freshB + " on upgrade"
	ma := strings.Index(mergeText, legacyA)
	reloadSent(map[sentKey][]span{
		legacyOriginMainSentKey(curKey, mergeText, sentKnown, "legacy-merge", true, true): {
			{start: ma, end: ma + len(legacyA), kind: "SECRET", by: ByKnown},
		},
	})
	placeholder("SECRET", freshB)
	noteScores(freshB, []span{{start: 0, end: len(freshB), kind: "SECRET", by: ByModel, score: 0.75}})

	if out, n := Mask(mergeText, Options{Secrets: true, Personal: true, Route: "legacy-merge", MinScore: 0.5}); n != 2 || strings.Contains(out, legacyA) || strings.Contains(out, freshB) {
		t.Fatalf("MinScore=0.5 merge with legacy non-empty failed: n=%d out=%q", n, out)
	}
	if out, n := Mask(mergeText, Options{Secrets: true, Personal: true, Route: "legacy-merge", MinScore: 0.9}); n != 1 || strings.Contains(out, legacyA) || !strings.Contains(out, freshB) {
		t.Fatalf("MinScore=0.9 should mask legacyA only (freshB score 0.75 < 0.9): n=%d out=%q", n, out)
	}
	// After another restart (empty memory), the migrated MinScore=0.5 key must
	// replay BOTH legacyA and freshB without re-discovering them.
	restartRedact(t, dir)
	if out, n := Mask(mergeText, Options{Secrets: true, Personal: true, Route: "legacy-merge", MinScore: 0.5}); n != 2 || strings.Contains(out, legacyA) || strings.Contains(out, freshB) {
		t.Fatalf("migrated MinScore=0.5 key missing merged spans after restart: n=%d out=%q", n, out)
	}

	// 7. Partial overlap (#8552): a legacy sentKnown record covering only the
	// domain ("aaa.com.cn") must NOT hide a newly matched known token whose span
	// starts inside the domain ("cn/<token>"). Both must be masked, Restore must
	// round-trip, and restarting with empty memory must replay both from the
	// migrated current key.
	const ovHost = "aaa.com.cn"
	const ovLink = "see https://" + ovHost + "/" + lisonToken + "/"
	oa := strings.Index(ovLink, ovHost)
	reloadSent(map[sentKey][]span{
		legacyOriginMainSentKey(curKey, ovLink, sentKnown, "legacy-overlap", true, true): {
			{start: oa, end: oa + len(ovHost), kind: "DOMAIN", by: ByKnown},
		},
	})
	placeholder("SECRET", "cn/"+lisonToken)
	noteScores("cn/"+lisonToken, []span{{start: 0, end: len("cn/" + lisonToken), kind: "SECRET", by: ByModel, score: 0.85}})

	ovOut, ovN := Mask(ovLink, Options{Secrets: true, Personal: true, Route: "legacy-overlap", MinScore: 0.8})
	if ovN != 2 || strings.Contains(ovOut, ovHost) || strings.Contains(ovOut, lisonToken) {
		t.Fatalf("partial overlap with legacy sentKnown leaked domain or token: n=%d out=%q", ovN, ovOut)
	}
	if back := Restore(ovOut, false); back != ovLink {
		t.Fatalf("partial overlap Restore = %q, want %q", back, ovLink)
	}
	restartRedact(t, dir)
	ovOut2, ovN2 := Mask(ovLink, Options{Secrets: true, Personal: true, Route: "legacy-overlap", MinScore: 0.8})
	if ovN2 != 2 || strings.Contains(ovOut2, ovHost) || strings.Contains(ovOut2, lisonToken) {
		t.Fatalf("migrated partial-overlap key after restart leaked domain or token: n=%d out=%q", ovN2, ovOut2)
	}
	if back := Restore(ovOut2, false); back != ovLink {
		t.Fatalf("migrated partial-overlap Restore = %q, want %q", back, ovLink)
	}
}

// Duplicate JSON member keys in the same object must not share signed paths:
// a thoughtSignature or signed assistant turn in one duplicate member must not
// exempt secrets in another duplicate member or a literal "key#2" member.
func TestDuplicateJSONKeysDoNotShareSignedPath(t *testing.T) {
	Forget()
	defer Forget()

	const secret = "sk-proj-0000001AbCdEfGhIjKlMnOp07919"
	const secret2 = "sk-proj-0000002XyZaBcDeFgHiJkLm07920"
	opts := Options{Secrets: true, Personal: true}

	// 1. Duplicate top-level "messages": first has thoughtSignature, second has a new API key.
	body1 := []byte(`{"messages":[{"thoughtSignature":"sig1","text":"keep alice@acme-corp.io"}],"messages":[{"role":"user","content":"key ` + secret + `"}]}`)
	out1, n1 := MaskJSON(body1, opts)
	if n1 == 0 || bytes.Contains(out1, []byte(secret)) {
		t.Fatalf("duplicate messages leaked secret in 2nd member: n=%d out=%s", n1, out1)
	}
	if !bytes.Contains(out1, []byte("keep alice@acme-corp.io")) {
		t.Fatalf("1st signed messages member was unexpectedly rewritten: %s", out1)
	}

	// 2. Reversed order: first has user API key, second has signed assistant turn.
	body2 := []byte(`{"messages":[{"role":"user","content":"key ` + secret + `"}],"messages":[{"role":"assistant","content":[{"type":"thinking","thinking":"plan","signature":"Eq1sig"},{"type":"text","text":"keep bob@acme-corp.io"}]}]}`)
	out2, n2 := MaskJSON(body2, opts)
	if n2 == 0 || bytes.Contains(out2, []byte(secret)) {
		t.Fatalf("reversed duplicate messages leaked secret in 1st member: n=%d out=%s", n2, out2)
	}
	if !bytes.Contains(out2, []byte("keep bob@acme-corp.io")) {
		t.Fatalf("2nd signed assistant turn was unexpectedly rewritten: %s", out2)
	}

	// 3. Nested duplicate keys and literal "a#2" key must all stay distinct.
	body3 := []byte(`{"outer":{"a":{"thoughtSignature":"sig1","text":"keep carol@acme-corp.io"},"a":{"text":"key ` + secret + `"},"a#2":{"text":"key ` + secret2 + `"}}}`)
	out3, n3 := MaskJSON(body3, opts)
	if n3 < 2 || bytes.Contains(out3, []byte(secret)) || bytes.Contains(out3, []byte(secret2)) {
		t.Fatalf("nested duplicate or literal #2 key leaked secret: n=%d out=%s", n3, out3)
	}
	if !bytes.Contains(out3, []byte("keep carol@acme-corp.io")) {
		t.Fatalf("sealed nested first duplicate key was rewritten: %s", out3)
	}

	// 4. Gemini signed model turn with duplicate functionCall.args keys must
	// protect every duplicate args member without leaking into unsigned turns.
	const callSecret1 = "sk-proj-0000003MnOpQrStUvWxYzAb07921"
	const callSecret2 = "sk-proj-0000004CdEfGhIjKlMnOpQr07922"
	const userSecret = "sk-proj-0000005StUvWxYzAbCdEfGh07923"
	body4 := []byte(`{"contents":[{"role":"model","parts":[{"thoughtSignature":"Eq1sig","text":"thinking"},{"functionCall":{"name":"notify","args":{"email":"first@acme-corp.io","key":"` + callSecret1 + `"},"args":{"email":"second@acme-corp.io","key":"` + callSecret2 + `"}}}]},{"role":"user","parts":[{"text":"new key ` + userSecret + `"}]}]}`)
	out4, n4 := MaskJSON(body4, opts)
	if n4 == 0 || bytes.Contains(out4, []byte(userSecret)) {
		t.Fatalf("unsigned user turn secret leaked beside Gemini signed call: n=%d out=%s", n4, out4)
	}
	for _, keep := range []string{"first@acme-corp.io", callSecret1, "second@acme-corp.io", callSecret2} {
		if !bytes.Contains(out4, []byte(keep)) {
			t.Errorf("Gemini signed duplicate functionCall.args rewrote %q: %s", keep, out4)
		}
	}
}

// Upgrading an existing known value's origin to ByYours must increment
// knownGen so Scrub invalidates previously memoized exemption results.
func TestOriginUpgradeInvalidatesScrubMemo(t *testing.T) {
	Forget()
	defer Forget()

	const v = "doccnAbCdEfGh123456"
	// First known as an ordinary SECRET (not ByYours).
	placeholder("SECRET", v)
	longDoc := "https://example.feishu.cn/docx/" + v + " " + strings.Repeat("padding words ", 30)
	if len(longDoc) < scrubMemoMin {
		t.Fatalf("test string too short for scrubMemo: %d < %d", len(longDoc), scrubMemoMin)
	}
	if got := Scrub(longDoc); got != longDoc {
		t.Fatalf("initial Scrub should exempt doc link and memoize it: got %q", got)
	}

	// Now a user rule matches the same value as SECRET, upgrading origins[v] -> ByYours.
	if out, n := Mask("token "+v, Options{Secrets: true, Rules: []Rule{{Kind: "SECRET", Regex: "(" + v + ")"}}}); n != 1 || strings.Contains(out, v) {
		t.Fatalf("user-rule Mask failed: n=%d out=%q", n, out)
	}

	// Scrubbing the identical long string must NOT reuse the stale exemption cache.
	got2 := Scrub(longDoc)
	if strings.Contains(got2, v) || !strings.Contains(got2, "[REDACTED:SECRET]") {
		t.Fatalf("Scrub reused stale memo after ByYours upgrade: %q", got2)
	}
}

// makeRoom must prune evicted values from origins while preserving ByYours
// origins for recently used values that remain in values.
func TestMakeRoomPreservesLiveOriginsAndPrunesEvicted(t *testing.T) {
	Forget()
	defer Forget()

	const oldV = "doccnEvictOrigin1111"
	const keepV = "doccnKeepOrigin22222"
	oldRule := []Rule{{Kind: "SECRET", Regex: "(" + oldV + ")"}}
	keepRule := []Rule{{Kind: "SECRET", Regex: "(" + keepV + ")"}}
	if _, n := Mask("a "+oldV, Options{Secrets: true, Rules: oldRule}); n != 1 {
		t.Fatalf("seed oldV: n=%d", n)
	}
	if _, n := Mask("b "+keepV, Options{Secrets: true, Rules: keepRule}); n != 1 {
		t.Fatalf("seed keepV: n=%d", n)
	}
	oldP := tag("SECRET", oldV)
	keepP := tag("SECRET", keepV)

	mu.Lock()
	used[oldP] = 0
	for i := len(values); i < maxValues; i++ {
		p := fmt.Sprint("pad", i)
		values[p], used[p] = "x", 1
	}
	clock += 2
	touch(keepP)
	makeRoom()
	_, oldOriginLeft := origins[oldV]
	keepOrigin := origins[keepV]
	mu.Unlock()

	if oldOriginLeft {
		t.Errorf("origins retained evicted value %q", oldV)
	}
	if keepOrigin != ByYours {
		t.Errorf("origins[%q] = %q, want %q", keepV, keepOrigin, ByYours)
	}
	// Surviving value must still override noDocLinks when replayed via ByKnown.
	if out, n := Mask("see https://example.feishu.cn/docx/"+keepV, Options{Secrets: true}); n != 1 || strings.Contains(out, keepV) {
		t.Fatalf("surviving ByYours value lost exemption override after makeRoom: n=%d out=%q", n, out)
	}
}

// When adding a brand-new ByYours value itself triggers makeRoom(), the new
// value must already be present in values before pruneOrigins runs so its
// ByYours origin is preserved.
func TestMakeRoomTriggeredByNewYoursValueKeepsOrigin(t *testing.T) {
	Forget()
	defer Forget()

	oldMax := maxValues
	maxValues = 16
	t.Cleanup(func() { maxValues = oldMax })

	mu.Lock()
	for i := 0; i < maxValues; i++ {
		p := fmt.Sprint("full", i)
		values[p], used[p] = "x", uint64(i+1)
	}
	mu.Unlock()

	const v = "doccnAbCdEfGh123456"
	if out, n := Mask("token "+v, Options{Secrets: true, Rules: []Rule{{Kind: "SECRET", Regex: "(" + v + ")"}}}); n != 1 || strings.Contains(out, v) {
		t.Fatalf("initial user-rule Mask failed: n=%d out=%q", n, out)
	}

	mu.RLock()
	gotOrigin := origins[v]
	mu.RUnlock()
	if gotOrigin != ByYours {
		t.Fatalf("origins[%q] = %q after makeRoom triggered by new value, want %q", v, gotOrigin, ByYours)
	}
	if out, n := Mask("see https://example.feishu.cn/docx/"+v, Options{Secrets: true}); n != 1 || strings.Contains(out, v) {
		t.Fatalf("doc-link replay dropped newly added ByYours value: n=%d out=%q", n, out)
	}
}

// Canceling ctx mid-scan (during a rules-only pass or during the second walk
// after the model has already returned) must not commit staged sentMemo or
// cleanMemo entries from earlier messages in the same request.
func TestCancelMidRulesAndPostModelWalkDoesNotPoisonMemo(t *testing.T) {
	holdClean(t)
	Forget()
	defer Forget()

	t.Run("rules-only-mid-walk-cancel", func(t *testing.T) {
		Forget()
		resetClean()
		const lateSecret = "LateCancelSecret99"
		pad := strings.Repeat("plain conversation words ", cleanMin/20)
		body := []byte(`{"messages":[{"role":"user","content":"` + pad + ` note ` + lateSecret + `"},{"role":"user","content":"DB_PASSWORD=TriggerCancel123"}]}`)

		ctx, cancel := context.WithCancel(context.Background())
		defer cancel()
		MaskJSON(body, Options{
			Secrets: true,
			Route:   "cancel-rules-mid",
			Ctx:     ctx,
			Seen:    func(Hit) { cancel() },
		})

		// Later turn discovers lateSecret on another route.
		if _, n := Mask("DB_PASSWORD="+lateSecret, Options{Secrets: true, Route: "elsewhere"}); n != 1 {
			t.Fatalf("seed lateSecret failed: n=%d", n)
		}

		// Retrying the exact same body on the same route must mask lateSecret
		// in message 0 (neither sentKnown nor cleanMemo may suppress it).
		out2, n2 := MaskJSON(body, Options{
			Secrets: true,
			Route:   "cancel-rules-mid",
			Ctx:     context.Background(),
		})
		if n2 < 2 || bytes.Contains(out2, []byte(lateSecret)) {
			t.Fatalf("retry after mid-rules cancel left lateSecret unmasked: n=%d out=%s", n2, out2)
		}
	})

	t.Run("post-model-mid-walk-cancel", func(t *testing.T) {
		Forget()
		resetClean()
		const name = "Fatima Rossi"
		pad := strings.Repeat("plain conversation words ", cleanMin/20)
		msg0 := pad + " please contact " + name + " about invoice 42"
		body := []byte(`{"messages":[{"role":"user","content":"` + msg0 + `"},{"role":"user","content":"DB_PASSWORD=TriggerPostModel99"}]}`)

		emptyModel := func(texts []string) [][]Found {
			return make([][]Found, len(texts))
		}
		findName := func(texts []string) [][]Found {
			out := make([][]Found, len(texts))
			for i, s := range texts {
				if at := strings.Index(s, name); at >= 0 {
					out[i] = []Found{{Start: at, End: at + len(name), Label: "private_person", Score: 0.95}}
				}
			}
			return out
		}

		// Turn 1: model returns empty, then ctx cancels during the second walk
		// while masking message 1. Neither sentModel nor cleanMemo may commit.
		ctx, cancel := context.WithCancel(context.Background())
		defer cancel()
		MaskJSON(body, Options{
			Secrets:  true,
			Personal: true,
			Route:    "cancel-post-model",
			Unread:   new(atomic.Bool),
			Ctx:      ctx,
			Model:    emptyModel,
			Seen:     func(Hit) { cancel() },
		})

		// Turn 2: model finds Fatima Rossi on retry; message 0 must NOT reuse
		// an empty sentModel or cleanMemo entry from the canceled Turn 1.
		out2, _ := MaskJSON(body, Options{
			Secrets:  true,
			Personal: true,
			Route:    "cancel-post-model",
			Unread:   new(atomic.Bool),
			Ctx:      context.Background(),
			Model:    findName,
		})
		if bytes.Contains(out2, []byte(name)) || !bytes.Contains(out2, []byte("{{PERSON_")) {
			t.Fatalf("retry after post-model mid-walk cancel leaked name: out=%s", out2)
		}
	})
}

// Both sentStage.commit and cleanPass.keep must refuse to populate global
// sentMemo / cleanMemo when Options is canceled (either via Ctx or Canceled).
func TestCanceledStageCommitAndCleanKeepSkipGlobalMemo(t *testing.T) {
	holdClean(t)
	Forget()
	defer Forget()
	resetClean()

	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	var flag atomic.Bool
	flag.Store(true)

	canceledCtx := Options{Secrets: true, Ctx: ctx}
	canceledFlag := Options{Secrets: true, Canceled: &flag}

	// 1. sentStage.commit skips global sentMemo when canceled, commits when uncanceled.
	sk := sentKey{9, 8, 7, 6}
	st := &sentStage{}
	st.put(sk, []span{{start: 0, end: 6, kind: "SECRET", by: ByKnown}})

	st.commit(&canceledCtx)
	st.commit(&canceledFlag)
	sentMemo.Lock()
	_, inCur := sentMemo.cur.get(sk)
	sentMemo.Unlock()
	if inCur {
		t.Fatal("sentStage.commit wrote to global sentMemo despite canceled Options")
	}

	uncanceled := Options{Secrets: true}
	st.commit(&uncanceled)
	sentMemo.Lock()
	_, inCur = sentMemo.cur.get(sk)
	sentMemo.Unlock()
	if !inCur {
		t.Fatal("sentStage.commit failed to write to global sentMemo when uncanceled")
	}

	// 2. cleanPass.keep skips global cleanMemo when canceled, commits when uncanceled.
	body := longTalk(10)
	co := cleanOptions()
	p := cleanOf(body, &co)
	if p == nil {
		t.Fatal("cleanOf returned nil")
	}

	p.keep(nil, &canceledCtx)
	p.keep(nil, &canceledFlag)
	cleanMemo.Lock()
	nClean := len(cleanMemo.cur)
	cleanMemo.Unlock()
	if nClean != 0 {
		t.Fatalf("cleanPass.keep wrote %d entries to cleanMemo despite canceled Options", nClean)
	}

	p.keep(nil, &co)
	cleanMemo.Lock()
	nClean = len(cleanMemo.cur)
	cleanMemo.Unlock()
	if nClean == 0 {
		t.Fatal("cleanPass.keep failed to write to cleanMemo when uncanceled")
	}
}
