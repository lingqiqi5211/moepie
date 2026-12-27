package redact

import (
	"math"
	"slices"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
)

// A value masked once is masked again wherever it is in a request, as it
// is, whatever is around it. The rules find a value by what is around it
// (DB_PASSWORD=, a bound an email may not touch), and the vendor answers
// about a placeholder in words of its own: "the password is {{SECRET_…}}",
// "write to {{EMAIL_…}}.". The agent reads the value there (Restore), and
// on the next turn that text comes back in the history, where no rule
// matches it. Matched as known, it goes as the same placeholder again.
//
// What is known is what values holds (in memory only, bounded by
// maxValues): the values of the placeholders made since magpie started,
// for every request alike, since a placeholder is the same for the same
// value whichever conversation it is in.

// minKnown is the shortest value matched as known. Shorter ones (a
// password of three letters in a URL, which the rule takes from its
// user:password@) would turn up all over ordinary text; 8 is what the rule
// for a password in an assignment asks of its value.
const minKnown = 8

type knownValue struct{ v, p, kind string }

var (
	// known are the values matched as known, by their first minKnown
	// bytes; guarded by mu, as values is
	known = map[string][]knownValue{}
	// crowded are those of a start more than knownFew of them have, by it,
	// in place of known's list (crowded.go)
	crowded = map[string]*crowd{}
	// knownBits has a bit for the first four bytes of each known value, so
	// most places in a text are passed over without a map lookup
	knownBits [1 << 14]uint64
	// knownGen changes whenever known does, with mu held; what Scrub
	// remembers is good only at the knownGen it was made at
	knownGen atomic.Uint64
)

// knownTried, set by a test, is told how many values and forks of a crowd
// were gone through to add a value, or for a text.
var knownTried func(n int)

func gram(s string, i int) uint32 {
	g := uint32(s[i]) | uint32(s[i+1])<<8 | uint32(s[i+2])<<16 | uint32(s[i+3])<<24
	return (g * 2654435761) >> 12 // 20 bits
}

// addKnown adds the value of placeholder p; called with mu held. The
// user's own words are left to Options.Words, which match them anywhere
// already, and are only as long as two letters.
func addKnown(p, v string) {
	kind := kindOf(p)
	if kind == "TERM" || len(v) < minKnown {
		return
	}
	head, k := v[:minKnown], knownValue{v, p, kind}
	if c := crowded[head]; c != nil {
		changed, tried := c.add(k)
		if changed {
			knownGen.Add(1)
		}
		if knownTried != nil {
			knownTried(tried)
		}
		return
	}
	few := known[head]
	if knownTried != nil {
		knownTried(len(few))
	}
	for i := range few {
		if few[i].v == v {
			if few[i].better(k) {
				knownGen.Add(1)
			}
			return
		}
	}
	if few = append(few, k); len(few) > knownFew {
		crowded[head] = newCrowd(few)
		delete(known, head)
	} else {
		known[head] = few
	}
	g := gram(v, 0)
	knownBits[g/64] |= 1 << (g % 64)
	knownGen.Add(1)
}

// reindexKnown makes known again from values, after some were let go;
// called with mu held.
func reindexKnown() {
	known = map[string][]knownValue{}
	crowded = map[string]*crowd{}
	knownBits = [1 << 14]uint64{}
	knownGen.Add(1)
	for p, v := range values {
		addKnown(p, v)
	}
}

// kindOf is the kind in a placeholder: SECRET of {{SECRET_abcdefgh}}, or
// a made-up key's (shape.go); called with mu held.
func kindOf(p string) string {
	if k, ok := shapes[p]; ok {
		return k
	}
	if i := strings.LastIndexByte(p, '_'); i > 2 {
		return p[2:i]
	}
	return ""
}

// kindCats are the categories each kind of personal data is found under
// (Options.covers): a user name is under both home folders and user@host.
// A kind not in it is a secret's, the user's rules' among them.
var kindCats = func() map[string][]string {
	m := map[string][]string{}
	for _, r := range rules {
		kinds := r.groups
		if len(kinds) == 0 {
			kinds = []string{r.kind}
		}
		for _, k := range kinds {
			if r.cat != "" && !slices.Contains(m[k], r.cat) {
				m[k] = append(m[k], r.cat)
			}
		}
	}
	// and the model's: a name it found is personal data, not a secret
	for _, k := range modelKinds {
		if c := modelCat(k); c != "" && !slices.Contains(m[k], c) {
			m[k] = append(m[k], c)
		}
	}
	return m
}()

// coversKind says o masks a known value of kind: a personal one when one
// of the categories it is found under is on, any other when o masks
// secrets.
func (o Options) coversKind(kind string) bool {
	cats, ok := kindCats[kind]
	if !ok {
		return o.Secrets
	}
	for _, c := range cats {
		if o.covers(c) {
			return true
		}
	}
	return false
}

// A value the model alone found is known at the score it had: it is
// masked again as known only while the user's slider (Options.MinScore)
// is at or below that. Moving the slider up did nothing to what the model
// had found at a lower score, until magpie started again ("即使把匹配拉到
// 0.95，也是一样行为", _kaichen on X, 10-28). One any other finder found
// (a rule, the user's words or rules) is known whatever the slider says,
// as it was.

// ruleFound is a value's score where no model found it.
const ruleFound = 2

// scores are the values found, with the model's best score for each
// (ruleFound where anything else found it); guarded by mu.
var scores = map[string]float64{}

// origins records ByYours for values originally matched by a user's own
// rule, so replaying them via ByKnown preserves user-rule precedence over
// built-in exemptions; guarded by mu.
var origins = map[string]string{}

// noteScores keeps what found's values in s were found at.
func noteScores(s string, found []span) {
	if len(found) == 0 {
		return
	}
	mu.Lock()
	defer mu.Unlock()
	if len(scores) >= maxValues {
		// forgotten, a value is known whatever the slider says, as all
		// were before
		scores = map[string]float64{}
	}
	if len(origins) >= maxValues {
		pruneOrigins()
	}
	for _, f := range found {
		if f.end-f.start < minKnown {
			continue
		}
		if f.yours() {
			v := s[f.start:f.end]
			if origins[v] != ByYours {
				origins[strings.Clone(v)] = ByYours
				// Upgrading an existing value's origin to ByYours can
				// disable built-in exemptions (e.g. noDocLinks), so
				// invalidate Scrub's memoized results.
				knownGen.Add(1)
			}
		}
		if f.by == ByKnown {
			continue
		}
		v, sc := s[f.start:f.end], float64(ruleFound)
		if f.by == ByModel && f.score > 0 {
			sc = f.score
		}
		if old, ok := scores[v]; !ok || sc > old {
			// v is a cut of s, the text the value was found in: a clone
			// is kept as the key, so the whole text is not held for as
			// long as the score is (#9996)
			scores[strings.Clone(v)] = sc
		}
	}
}

// knownSpans are where s has a known value o masks (coversKind). Where two
// start at the same place, the longer; one that starts inside another and
// runs on past it is there too, for apply to mask what it has past the
// first (pastUsers). The scan once went on from the end of each value it
// met, so such a value was never found: LisonFan's domain, known from
// their rule's hits, hid the token known as "cn/2dP9…" in
// https://aaa.com.cn/2dP9…vud/, and the token went as written whenever the
// domain did not (#8552, xMopf7RF on X).
func knownSpans(s string, o Options) []span {
	if !o.Secrets && !o.Personal || len(s) < minKnown {
		return nil
	}
	mu.RLock()
	defer mu.RUnlock()
	if len(known) == 0 && len(crowded) == 0 {
		return nil
	}
	var out []span
	var near []knownValue // a crowd's values that may be at i
	tried := 0
	end := 0 // where the values found so far end
	for i := 0; i+minKnown <= len(s); i++ {
		if g := gram(s, i); knownBits[g/64]&(1<<(g%64)) == 0 {
			continue
		}
		var best *knownValue
		head := s[i : i+minKnown]
		here := known[head]
		if c := crowded[head]; c != nil {
			var n int
			near, n = c.startOf(s[i:], near[:0])
			here, tried = near, tried+n
		}
		for j, k := range here {
			tried++
			if !strings.HasPrefix(s[i:], k.v) {
				continue
			}
			if !o.coversKind(k.kind) {
				continue
			}
			sc, scored := scores[k.v]
			if scored && sc < o.MinScore {
				continue // the model's alone, under the slider
			}
			if scored && sc < ruleFound && k.kind == "SECRET" && wordsOnly(k.v) && !assignedSecret(s, i) {
				// words the model alone took for a secret, as modelFits
				// lets go now: what a magpie before it had remembered
				// (drizzle-orm, dniray on Discord, v0.1.1976)
				continue
			}
			if scored && sc < ruleFound && k.kind == "SECRET" && codeName(k.v) && !credentialAt(s, i) {
				continue
			}
			if scored && sc < ruleFound && k.kind == "SECRET" && fileMode(k.v) {
				continue
			}
			if best != nil && len(k.v) <= len(best.v) || !standsAlone(k.kind, s, i, i+len(k.v)) {
				continue
			}
			if k.kind == "PASSWORD" && namedFile(s, i, i+len(k.v)) {
				// 2026.xlsx of 密码2026.xlsx, which a magpie before
				// passwordAt had taken for the password
				continue
			}
			if packageAt(s, i, i+len(k.v)) {
				// the module an import loads, a manifest's dependency:
				// what masked it before had taken a package's name for a
				// secret (dniray, v0.1.1965)
				continue
			}
			best = &here[j]
		}
		if best != nil && i+len(best.v) > end {
			out = append(out, span{i, i + len(best.v), best.kind, ByKnown, 0, false, origins[best.v]})
			end = i + len(best.v)
		}
	}
	if knownTried != nil {
		knownTried(tried)
	}
	return out
}

// standsAlone says s[a:b] is the known value itself, not a piece of a
// longer one: a number with no letter or digit beside it (as the rules
// take one: 9f13800138000abc is a hash's piece), an email that is not part
// of a longer address (though a full stop may end the sentence after it),
// a secret with no letter or digit against it (twelve hex digits a rule of
// the user's took are also in the middle of a hash).
func standsAlone(kind, s string, a, b int) bool {
	before, after := byte(0), byte(0)
	if a > 0 {
		before = s[a-1]
	}
	if b < len(s) {
		after = s[b]
	}
	is := func(c byte, set string) bool { return c != 0 && strings.IndexByte(set, c) >= 0 }
	switch kind {
	case "PHONE", "BANK_CARD", "ID_CARD", "IBAN", "SSN", "PASSPORT", "SERIAL":
		return !is(before, alnum) && !is(after, alnum)
	case "IP", "MAC":
		// not a piece of a longer address or a version: 1.2.3.45, 1.2.3.4.5
		if is(before, alnum+".:") || is(after, alnum+":") {
			return false
		}
		return after != '.' || b+1 >= len(s) || !is(s[b+1], digits)
	case "USERNAME":
		return nameAlone(s, a, b)
	case "EMAIL":
		if is(before, alnum+"._%+-") || is(after, alnum+"_%+") {
			return false
		}
		// a.b@c.com.cn is another address; a.b@c.com. ends a sentence
		return !is(after, ".-") || b+1 >= len(s) || !is(s[b+1], alnum)
	}
	return !(is(before, alnum) && is(s[a], alnum)) && !(is(after, alnum) && is(s[b-1], alnum))
}

// A text sent before goes again as it went: the model's finds in it and
// the known values found in it the first time it was masked for a route
// are the ones masked in it there from then on. A value that became known
// since is masked in new text only, and so is one the model found in the
// text only since.
//
// An agent sends its whole conversation on every turn, and a vendor
// caches it by its bytes up to a mark (Anthropic's cache_control, the
// prefix OpenAI and DeepSeek cache on their own). A value found by a rule
// in a turn's tool output became known, and the next turn masked it again
// in the system prompt and every earlier message that had it as written:
// the prefix changed at its first block, and a 400K-token conversation was
// written to the cache whole instead of read (audie on Discord: cache_read
// 0 and cache_write 412,081 to 426,782 on four turns, ten seconds apart).
// The local model did the same: a tool's output it hadn't read in the
// request's wait (masking's defaultWait, pii.Partial) went with the rules'
// masking alone, and the next turn, the model having read it, masked a
// name in it, so everything from that message on was a new prompt to the
// vendor (vvrfxyz on X: dsh's cache hits fell with masking on; replayed
// on a Linux CPU, 12% of the history resent was rewritten).
//
// Masking it there keeps nothing from the vendor: the text went to it as
// written. That holds only where it went, so what is remembered is kept
// by Route, the providers the request could reach: on another route (the
// user picked another model, a provider of its own) the text is masked
// with what is known and found now. Within a route of several providers
// (fallbacks, a routing group's members) the text goes to a member that
// may not have had it, in the form any of them could have been sent it
// the first time. A request with no route (a search's query, an
// embedding's input: nothing a vendor caches) keeps the known values it
// first went with, and has the model's finds of now.
//
// What is remembered is a hash of the route, the text and of what o
// covers, keyed by the placeholders' key, and the places masked in it;
// nothing of a value. It is kept on disk too (sent_file.go), so a restart
// or an update sends a conversation going on as it went. A text no longer
// remembered (sentEntries) is masked with what is known and found then; a
// change to what o covers (a kind turned on, the model's threshold, the
// model itself) is another text.
const sentEntries = 1 << 17 // a text's model finds and its known values are two

// What sentSpans remembers of a text: the model's finds in it, the
// known values in it, or the known values in a text of a turn the vendor
// signed where magpie had put them back (putBackAt). sentRestored is a
// value put back where it was (putback.go), and sentSignedAsBefore a
// signed text that goes as magpie sent it before put-backs were kept
// (maskSigned), each with no places.
const (
	sentModel byte = iota + 1
	sentKnown
	sentSigned
	sentRestored
	sentSignedAsBefore
)

var sentMemo struct {
	sync.Mutex
	cur, old sentGen
}

// sentKey is the first half of a text's keyed hash. 128 bits keep the
// texts remembered (2^18 at most) apart as well as 256 do, and a text
// with nothing masked is held in those 16 bytes and no more (hashTable).
type sentKey [16]byte

// sentPlace is a span as the memo keeps it: 24 bytes where a span is 80,
// its kind, finder and origin names indexes into sentNames.
type sentPlace struct {
	start, end       uint32
	score            float64
	kind, by, origin uint16
	bare             bool
}

// sentNames are the kinds and finders' names the memo's places name,
// each once; held with sentMemo. They are few (magpie's kinds, the
// user's own rules' and the finders), and never let go: a generation
// kept anywhere names them by index.
var sentNames struct {
	list []string
	at   map[string]uint16
}

// sentName is name's index in sentNames, false when it has no room left.
func sentName(name string) (uint16, bool) {
	if i, ok := sentNames.at[name]; ok {
		return i, true
	}
	if len(sentNames.list) > math.MaxUint16 {
		return 0, false
	}
	if sentNames.at == nil {
		sentNames.at = make(map[string]uint16)
	}
	i := uint16(len(sentNames.list))
	sentNames.list = append(sentNames.list, name)
	sentNames.at[name] = i
	return i, true
}

// sentGen is one generation of the memo. Nine texts in ten have nothing
// masked in them; their value is 0. Text v's places are, else,
// places[at[v-1]:at[v]], every text's in one slice: no slice of its own a
// text, and no map value of a slice's 24 bytes.
type sentGen struct {
	texts  hashTable
	at     []uint32
	places []sentPlace
}

// get is k's places: false when k is not in g; none for a text with
// nothing masked. They are g's own, not to be written.
func (g *sentGen) get(k sentKey) ([]sentPlace, bool) {
	v, ok := g.texts.get(k)
	return g.placesOf(v), ok
}

// placesOf is the places of the text whose value is v.
func (g *sentGen) placesOf(v uint32) []sentPlace {
	if v == 0 {
		return nil
	}
	return g.places[g.at[v-1]:g.at[v]]
}

// put remembers k's places, copied; false when g has no room for them.
func (g *sentGen) put(k sentKey, pl []sentPlace) bool {
	v, ok := g.keep(pl)
	if ok {
		g.texts.put(k, v)
	}
	return ok
}

// keep copies the places of a text and gives its value; false when g has
// no room for them.
func (g *sentGen) keep(pl []sentPlace) (uint32, bool) {
	if len(pl) == 0 {
		return 0, true
	}
	if uint64(len(g.places))+uint64(len(pl)) > math.MaxUint32 || len(g.at) >= math.MaxUint32 {
		return 0, false
	}
	if len(g.at) == 0 {
		g.at = append(g.at, 0)
	}
	g.places = append(g.places, pl...)
	g.at = append(g.at, uint32(len(g.places)))
	return uint32(len(g.at) - 1), true
}

// sentPlaces is sp as the memo keeps it; false when a span can't be kept
// so (a place past 4 GB, no room for a name), and the text isn't
// remembered. Called with sentMemo held.
func sentPlaces(sp []span) ([]sentPlace, bool) {
	if len(sp) == 0 {
		return nil, true
	}
	pl := make([]sentPlace, len(sp))
	for i, s := range sp {
		if s.start < 0 || s.end < s.start || uint64(s.end) > math.MaxUint32 {
			return nil, false
		}
		kind, ok := sentName(s.kind)
		if !ok {
			return nil, false
		}
		by, ok := sentName(s.by)
		if !ok {
			return nil, false
		}
		origin, ok := sentName(s.origin)
		if !ok {
			return nil, false
		}
		pl[i] = sentPlace{start: uint32(s.start), end: uint32(s.end), score: s.score, kind: kind, by: by, origin: origin, bare: s.bare}
	}
	return pl, true
}

// sentSpansOf is pl as spans, a slice of the caller's own. Called with
// sentMemo held.
func sentSpansOf(pl []sentPlace) []span {
	if len(pl) == 0 {
		return nil
	}
	sp := make([]span, len(pl))
	for i, p := range pl {
		sp[i] = span{start: int(p.start), end: int(p.end), kind: sentNames.list[p.kind], by: sentNames.list[p.by], score: p.score, bare: p.bare, origin: sentNames.list[p.origin]}
	}
	return sp
}

// appendSentHeaderLegacy appends the header written by earlier releases
// (origin/main), where sentKnown did not hash o.MinScore.
func appendSentHeaderLegacy(b []byte, what byte, o Options) []byte {
	b = strconv.AppendInt(b, int64(what), 10)
	b = append(b, 0)
	b = strconv.AppendQuote(b, o.Route)
	b = append(b, 0)
	b = strconv.AppendBool(b, o.Secrets)
	b = append(b, 0)
	b = strconv.AppendBool(b, o.Personal)
	b = append(b, 0)
	if what == sentModel {
		// A name beside an app's word may stay in ordinary text, but is
		// masked in tool arguments: modelFits reads this context too.
		b = strconv.AppendBool(b, o.Model != nil)
		b = append(b, 0)
		b = strconv.AppendBool(b, o.NamesByModel)
		b = append(b, 0)
		b = strconv.AppendFloat(b, o.MinScore, 'g', -1, 64)
		b = append(b, 0)
		b = strconv.AppendBool(b, o.args)
		b = append(b, 0)
	}
	if len(o.Kinds) > 0 {
		kinds := make([]string, 0, len(o.Kinds))
		for k, on := range o.Kinds {
			if on {
				kinds = append(kinds, k+"=true")
			} else {
				kinds = append(kinds, k+"=false")
			}
		}
		slices.Sort(kinds)
		for i, kv := range kinds {
			if i > 0 {
				b = append(b, ',')
			}
			b = append(b, kv...)
		}
	}
	return append(b, 0)
}

// appendSentHeader appends what a sent text's key hashes before the text.
func appendSentHeader(b []byte, what byte, o Options) []byte {
	b = strconv.AppendInt(b, int64(what), 10)
	b = append(b, 0)
	b = strconv.AppendQuote(b, o.Route)
	b = append(b, 0)
	b = strconv.AppendBool(b, o.Secrets)
	b = append(b, 0)
	b = strconv.AppendBool(b, o.Personal)
	b = append(b, 0)
	if what == sentModel {
		// A name beside an app's word may stay in ordinary text, but is
		// masked in tool arguments: modelFits reads this context too.
		b = strconv.AppendBool(b, o.Model != nil)
		b = append(b, 0)
		b = strconv.AppendBool(b, o.NamesByModel)
		b = append(b, 0)
		b = strconv.AppendFloat(b, o.MinScore, 'g', -1, 64)
		b = append(b, 0)
		b = strconv.AppendBool(b, o.args)
		b = append(b, 0)
	} else if what == sentKnown {
		// knownSpans filters model-only known values by o.MinScore.
		b = strconv.AppendFloat(b, o.MinScore, 'g', -1, 64)
		b = append(b, 0)
	}
	if len(o.Kinds) > 0 {
		kinds := make([]string, 0, len(o.Kinds))
		for k, on := range o.Kinds {
			if on {
				kinds = append(kinds, k+"=true")
			} else {
				kinds = append(kinds, k+"=false")
			}
		}
		slices.Sort(kinds)
		for i, kv := range kinds {
			if i > 0 {
				b = append(b, ',')
			}
			b = append(b, kv...)
		}
	}
	return append(b, 0)
}

// sentLegacyAccept says a legacy sentKnown record pl (written by origin/main,
// which did not hash o.MinScore) may be reused for o:
//   - when MinScore == 0, both empty and non-empty legacy records match (covers
//     rules-only runs and signed-turn history recovery);
//   - when MinScore > 0, only non-empty legacy records (secrets masked before
//     an upgrade) are reused, never empty ones that could suppress detection
//     across thresholds.
func sentLegacyAccept(o Options, pl []sentPlace) bool {
	return o.MinScore == 0 || len(pl) > 0
}

// sentStage buffers new sentMemo writes for a cancelable request until
// masking finishes without cancellation, preventing mid-request cancels
// from leaving partial entries in global sentMemo.
type sentStage struct {
	pending map[sentKey][]span
	order   []sentKey
}

func (st *sentStage) get(k sentKey) ([]span, bool) {
	if st == nil || st.pending == nil {
		return nil, false
	}
	sp, ok := st.pending[k]
	if !ok {
		return nil, false
	}
	return slices.Clone(sp), true
}

func (st *sentStage) put(k sentKey, sp []span) {
	if st.pending == nil {
		st.pending = make(map[sentKey][]span)
	}
	if _, exists := st.pending[k]; !exists {
		st.order = append(st.order, k)
		st.pending[k] = slices.Clone(sp)
	}
}

func (st *sentStage) commit(o *Options) {
	if st == nil || len(st.order) == 0 || o.canceled() {
		return
	}
	sentMemo.Lock()
	defer sentMemo.Unlock()
	if o.canceled() {
		return
	}
	loadSent()
	for _, k := range st.order {
		if _, exists := sentMemo.cur.get(k); exists {
			continue
		}
		if pl, ok := sentPlaces(st.pending[k]); ok && sentAdd(k, pl) {
			sentChanged(k)
		}
	}
}

// mergeLegacySpans keeps every span in legacy and adds any span from cur
// that is not already completely covered by an equally protective legacy span
// (same kind and not upgrading origin to ByYours), ordered by start (longest
// first). Partially overlapping spans (such as a known token starting inside a
// known domain, #8552) are kept so apply and pastUsers mask the extending tail.
func mergeLegacySpans(legacy, cur []span) []span {
	if len(cur) == 0 {
		return legacy
	}
	var added []span
	for _, c := range cur {
		covered := slices.ContainsFunc(legacy, func(l span) bool {
			return l.start <= c.start && c.end <= l.end &&
				c.kind == l.kind && (!c.yours() || l.yours())
		})
		if !covered {
			added = append(added, c)
		}
	}
	if len(added) == 0 {
		return legacy
	}
	out := make([]span, 0, len(legacy)+len(added))
	out = append(out, legacy...)
	out = append(out, added...)
	slices.SortStableFunc(out, func(a, b span) int {
		if a.start != b.start {
			return a.start - b.start
		}
		return b.end - a.end
	})
	return out
}

// sentKeyFor is s's key in sentMemo, by what is remembered of it and what
// o masks. The keys are kept on disk: what they are made of never changes.
func sentKeyFor(curKey []byte, s string, what byte, o Options, legacy bool) sentKey {
	k := o.keys
	if k == nil {
		k = takeKeys()
		defer giveKeys(k)
	}
	return k.sent(curKey, s, what, &o, legacy)
}

// sentPeek is what sentSpans has of s under what, if it has it, and
// nothing found for it when it hasn't: sentSpans then finds and keeps it.
func sentPeek(what byte, s string, o Options) ([]span, bool) {
	if !o.Secrets && !o.Personal {
		return nil, false
	}
	curKey := key()
	sk := sentKeyFor(curKey, s, what, o, false)
	if sp, ok := o.stage.get(sk); ok {
		if slices.ContainsFunc(sp, func(x span) bool { return x.end > len(s) || x.start > x.end }) {
			return nil, false
		}
		return sp, true
	}
	sentMemo.Lock()
	loadSent()
	pl, ok := sentMemo.cur.get(sk)
	if !ok {
		if pl, ok = sentMemo.old.get(sk); ok {
			sentAdd(sk, pl) // still in use: kept past the next turnover
		}
	}
	if !ok && what == sentKnown {
		lk := sentKeyFor(curKey, s, what, o, true)
		lpl, lok := sentMemo.cur.get(lk)
		fromOld := false
		if !lok {
			lpl, lok = sentMemo.old.get(lk)
			fromOld = lok
		}
		if lok && sentLegacyAccept(o, lpl) {
			if fromOld {
				sentAdd(lk, lpl) // still in use
			}
			pl, ok = lpl, true
		}
	}
	var sp []span
	if ok {
		sp = sentSpansOf(pl)
	}
	sentMemo.Unlock()
	if !ok || slices.ContainsFunc(sp, func(x span) bool { return x.end > len(s) || x.start > x.end }) {
		return nil, false
	}
	return sp, true
}

// sentHad says s was masked under what by an earlier magpie: kept under
// the header of now or of before.
func sentHad(what byte, s string, o Options) bool {
	if !o.Secrets && !o.Personal || len(s) < minKnown {
		return false
	}
	curKey := key()
	sk := sentKeyFor(curKey, s, what, o, false)
	if _, ok := o.stage.get(sk); ok {
		return true
	}
	sentMemo.Lock()
	defer sentMemo.Unlock()
	loadSent()
	if _, ok := sentMemo.cur.get(sk); ok {
		return true
	}
	if _, ok := sentMemo.old.get(sk); ok {
		return true
	}
	if what == sentKnown {
		lk := sentKeyFor(curKey, s, what, o, true)
		if lpl, ok := sentMemo.cur.get(lk); ok && sentLegacyAccept(o, lpl) {
			return true
		}
		if lpl, ok := sentMemo.old.get(lk); ok && sentLegacyAccept(o, lpl) {
			return true
		}
	}
	return false
}

// sentMark keeps s under what, with no places.
func sentMark(what byte, s string, o Options) {
	if o.canceled() {
		return
	}
	sk := sentKeyFor(key(), s, what, o, false)
	if o.stage != nil {
		o.stage.put(sk, nil)
		return
	}
	sentMemo.Lock()
	defer sentMemo.Unlock()
	loadSent()
	if _, ok := sentMemo.cur.get(sk); !ok && sentAdd(sk, nil) {
		sentChanged(sk)
	}
}

// sentSpans is find()'s spans (modelSpans or knownSpans, as what says) for
// text going to a vendor: the same as the first time s was masked on
// o.Route under what o covers.
func sentSpans(what byte, s string, o Options, find func() []span) []span {
	knownOnes := what == sentKnown || what == sentSigned
	if !o.Secrets && !o.Personal || knownOnes && len(s) < minKnown {
		if knownOnes {
			return nil
		}
		return find()
	}
	if what == sentModel && (o.Model == nil || o.Route == "") {
		// no model: nothing to remember. No route (a search's query, an
		// embedding's input, nothing a vendor caches): what the model
		// finds now, wherever it goes
		return find()
	}
	curKey := key()
	sk := sentKeyFor(curKey, s, what, o, false)
	if sp, ok := o.stage.get(sk); ok {
		if !slices.ContainsFunc(sp, func(x span) bool { return x.end > len(s) || x.start > x.end }) {
			return sp
		}
	}
	sentMemo.Lock()
	loadSent()
	pl, ok := sentMemo.cur.get(sk)
	legacy := false
	if !ok {
		if pl, ok = sentMemo.old.get(sk); ok {
			sentAdd(sk, pl) // still in use: kept past the next turnover
		}
	}
	if !ok && what == sentKnown {
		lk := sentKeyFor(curKey, s, what, o, true)
		lpl, lok := sentMemo.cur.get(lk)
		fromOld := false
		if !lok {
			lpl, lok = sentMemo.old.get(lk)
			fromOld = lok
		}
		if lok && sentLegacyAccept(o, lpl) {
			if fromOld {
				sentAdd(lk, lpl) // still in use
			}
			pl, ok, legacy = lpl, true, true
		}
	}
	var sp []span
	if ok {
		sp = sentSpansOf(pl)
	}
	valid := ok && !slices.ContainsFunc(sp, func(x span) bool { return x.end > len(s) || x.start > x.end })
	if valid && legacy && o.MinScore == 0 && o.stage == nil {
		if _, exists := sentMemo.cur.get(sk); !exists && sentAdd(sk, pl) {
			sentChanged(sk)
		}
	}
	sentMemo.Unlock()
	if valid {
		if legacy && what == sentKnown && o.MinScore > 0 {
			sp = mergeLegacySpans(sp, find())
			if !o.canceled() {
				if o.stage != nil {
					o.stage.put(sk, sp)
				} else {
					sentMemo.Lock()
					if _, exists := sentMemo.cur.get(sk); !exists {
						if mpl, ok := sentPlaces(sp); ok && sentAdd(sk, mpl) {
							sentChanged(sk)
						}
					}
					sentMemo.Unlock()
				}
			}
			return sp
		}
		if legacy && o.stage != nil && !o.canceled() {
			o.stage.put(sk, sp)
		}
		return sp
	}
	sp = find()
	if o.canceled() {
		return sp
	}
	if o.stage != nil {
		o.stage.put(sk, sp)
		return sp
	}
	sentMemo.Lock()
	if pl, ok := sentPlaces(sp); ok && sentAdd(sk, pl) {
		sentChanged(sk) // a text new to the file, written for the next start
	}
	sentMemo.Unlock()
	return sp
}

// sentAdd is called with sentMemo held. Two generations, as scrubMemo
// keeps: when the newer is full it becomes the older.
func sentAdd(k sentKey, pl []sentPlace) bool {
	if sentMemo.cur.texts.len() >= sentEntries {
		sentMemo.cur.texts.done()
		sentMemo.old, sentMemo.cur = sentMemo.cur, sentGen{}
	}
	return sentMemo.cur.put(k, pl)
}

// resetSent forgets the texts sent (a test starts from nothing).
func resetSent() {
	sentMemo.Lock()
	defer sentMemo.Unlock()
	sentMemo.cur, sentMemo.old = sentGen{}, sentGen{}
	sentFile.Lock()
	sentFile.fresh, sentFile.lost = nil, true // the file is written whole, without what was let go of
	sentFile.Unlock()
	resetClean()
}
