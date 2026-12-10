package gateway

import (
	"sync/atomic"
	"unsafe"

	"github.com/yetone/magpie/internal/provider"
)

// bodyFacts is what the readers of a request's conversation that only
// read it take from it: the turn count (turnOf), the folder its agent
// works in and whether that is a git repository, as the text says
// (dirOf, tellWorkPlace). A body that doesn't parse says none of them.
type bodyFacts struct {
	turn     int
	within   bool
	dir, git string
}

// factsOf is bodyFacts of body, read in protocol proto. Each of its
// readers parsed the whole conversation, every message and tool output
// decoded into strings of its own, one just after the other: a 2 MB
// conversation was decoded twice over on every request for a number and
// a folder (yg6888 on X: ~1 GB).
//
// For a body being served (holdBody), the facts are kept while the body
// is held, so it is parsed for them once: they are a few words, kept
// whole, where keeping the parse itself would keep a copy of the
// conversation for the request's life.
func factsOf(proto provider.Protocol, body []byte) bodyFacts {
	if len(body) < validMemoMin {
		return shortFactsOf(proto, body)
	}
	key := unsafe.SliceData(body)
	heldBodies.Lock()
	e, ok := heldBodies.facts[key]
	heldBodies.Unlock()
	if ok && e.n == len(body) && e.proto == proto {
		return e.facts
	}
	f := readFacts(proto, body)
	heldBodies.Lock()
	defer heldBodies.Unlock()
	// only while body is held, whole: one released may be freed, and its
	// memory given to another body that would read as this one. A body
	// read in two protocols keeps the last.
	if l := heldBodies.list.Load(); l != nil {
		for _, b := range *l {
			if unsafe.SliceData(b) == key && len(b) == len(body) {
				if heldBodies.facts == nil {
					heldBodies.facts = map[*byte]heldFacts{}
				}
				heldBodies.facts[key] = heldFacts{n: len(body), proto: proto, facts: f}
				break
			}
		}
	}
	return f
}

// shortFacts is the last short bodies' bodyFacts, each body known by its
// length and a hash under parsedSeed. A body under validMemoMin is never
// held, so it was parsed again for each reader: three times for every
// request a short conversation makes (a 25 KB one: ~51 KB and two parses
// a request more than one).
var shortFacts struct {
	sync.Mutex
	ring [16]shortFactsEntry
	next int
}

type shortFactsEntry struct {
	n     int
	sum   uint64
	proto provider.Protocol
	f     bodyFacts
}

// shortFactsOf is factsOf for a body too short to be held: one under
// parsedMemoMin is parsed again sooner than it is summed.
func shortFactsOf(proto provider.Protocol, body []byte) bodyFacts {
	if len(body) < parsedMemoMin {
		return readFacts(proto, body)
	}
	n, sum := len(body), maphash.Bytes(parsedSeed, body)
	same := func(e shortFactsEntry) bool { return e.n == n && e.sum == sum && e.proto == proto }
	shortFacts.Lock()
	if i := slices.IndexFunc(shortFacts.ring[:], same); i >= 0 {
		f := shortFacts.ring[i].f
		shortFacts.Unlock()
		return f
	}
	shortFacts.Unlock()
	f := readFacts(proto, body)
	shortFacts.Lock()
	if !slices.ContainsFunc(shortFacts.ring[:], same) {
		shortFacts.ring[shortFacts.next] = shortFactsEntry{n: n, sum: sum, proto: proto, f: f}
		shortFacts.next = (shortFacts.next + 1) % len(shortFacts.ring)
	}
	shortFacts.Unlock()
	return f
}

// readFacts parses body for its bodyFacts.
func readFacts(proto provider.Protocol, body []byte) bodyFacts {
	if f := factsParsed.Load(); f != nil {
		(*f)(body)
	}
	req, err := parseIn(proto, body, true)
	if err != nil {
		return bodyFacts{}
	}
	var f bodyFacts
	f.turn, f.within = turnIn(req)
	f.dir, f.git = workPlace(req)
	return f
}

// heldFacts is a held body's bodyFacts (factsOf).
type heldFacts struct {
	n     int
	proto provider.Protocol
	facts bodyFacts
}

// factsParsed, when set (tests), is told of each body readFacts parses.
var factsParsed atomic.Pointer[func(body []byte)]
