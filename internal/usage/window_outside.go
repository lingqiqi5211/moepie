package usage

// Use of an account outside magpie (another person's, another computer's)
// is in the share its vendor reads and in none of magpie's calls, so a whole
// reckoned from the two reads low: an account two people share, used up,
// told what magpie alone had spent as its whole. The window's kept readings
// tell the two apart: read stretch by stretch (stretchesOf), a fall with
// no call of magpie's near it is use elsewhere, and use elsewhere beside
// magpie's calls only ever makes a stretch cheaper than it is, so what a
// point really holds is at the upper edge of what the stretches say, not at
// their mean. With no such use to be seen nothing here is changed: an
// account's only user keeps the plain reckoning, never its upper edge.
//
// The figures are set by TestOutsideUseSimulated, whose windows have a known
// whole: its table is what each of them costs or saves.

import (
	"cmp"
	"math"
	"slices"
	"time"

	"github.com/yetone/magpie/internal/provider"
)

const (
	// outsideLag is how long after magpie's last call a fall may still be
	// that call's, read late by the vendor; at 6 minutes one lone user in a
	// hundred, read up to 8 minutes late, was taken for two
	outsideLag = 10 * time.Minute
	// outsideGap is the pause between calls that is still one spell of use
	outsideGap = 2 * time.Minute
	// outsideLeast and outsidePart are the points, and the part of the fall,
	// away from magpie's calls that show use elsewhere
	outsideLeast, outsidePart = 3.0, 0.05
	// blockFall is the fall a block of stretches is judged by: a rounded
	// percent is off by up to a point, so a smaller one says little and a
	// larger one mixes clean use with shared
	blockFall = 4.0
	// cleanBlocks and cleanFall are the fewest blocks and points an upper
	// edge is read from, and cleanBand how far under its top one still is on
	// it (rounding and a model's own spread)
	cleanBlocks, cleanFall, cleanBand = 3, 12.0, 0.7
	// ownModel is the part of a block's spend that makes it one model's:
	// vendors weigh models otherwise than their prices do
	ownModel = 0.8
	// sharedBlocks is the part of the blocks' fall magpie's calls make, by
	// the upper edge, under which the rest was used elsewhere beside them,
	// once use elsewhere is known of. sharedAlone is that part where the
	// blocks are the only sign of it: blocks of one model, of aloneFall
	// points and aloneSpell of use at least, so neither a late reading nor
	// another model makes one user look like two
	sharedBlocks, sharedAlone = 0.85, 0.6
	aloneFall, aloneSpell     = 5.0, 30 * time.Minute
	// outsideMinor is the part of the fall used elsewhere, with as much
	// again beside magpie's calls as its pace between them makes, that is
	// simply left out: past it the whole may read low, and isn't told where
	// no upper edge can be read
	outsideMinor = 0.2
	// outsideRolls is how far a window's reset may move in one cycle: one
	// that moves with the clock gives its share back as it goes, and its
	// falls aren't what was used
	outsideRolls = 5 * time.Minute
)

// outsideUse is what use of an account outside magpie took of a window:
// its points of the share, whether some may have gone unseen beside
// magpie's own calls (low), and whether there is use elsewhere but too
// little of magpie's alone to reckon the whole from (unclear).
type outsideUse struct {
	points       float64
	low, unclear bool
}

// useBlock is magpie's calls over a fall of the share: their weight, by
// model too, and how long they went on.
type useBlock struct {
	fell, weight float64
	spell        time.Duration
	models       map[string]float64
}

func (b useBlock) ratio() float64 { return b.weight / b.fell }

// model is the one b's calls are nearly all to, or "".
func (b useBlock) model() string {
	for m, w := range b.models {
		if w >= ownModel*b.weight {
			return m
		}
	}
	return ""
}

// sumBlocks is bs as one block, models aside.
func sumBlocks(bs []useBlock) (sum useBlock) {
	for _, b := range bs {
		sum.fell += b.fell
		sum.weight += b.weight
		sum.spell += b.spell
	}
	return sum
}

// windowReadings is the readings of w from start to at that its cycle's
// falls are read from: with the window's own start, all of it left, before
// them where none was made then.
func windowReadings(pts []provider.QuotaPoint, w provider.QuotaWindow, start, at time.Time) []provider.QuotaPoint {
	n, _ := slices.BinarySearchFunc(pts, at, func(p provider.QuotaPoint, t time.Time) int {
		return cmp.Or(p.At.Compare(t), -1) // past those at t
	})
	cycle := cycleReadings(pts[:n], w, at)
	i := slices.IndexFunc(cycle, func(p provider.QuotaPoint) bool { return !p.At.Before(start) })
	if i != 0 || !cycle[0].At.After(start) {
		return cycle[max(i, 0):]
	}
	return slices.Insert(slices.Clone(cycle), 0, provider.QuotaPoint{At: start, Left: 100, ResetsAt: cycle[0].ResetsAt})
}

// outsideIn is the use elsewhere of a window with readings pts and calls,
// magpie's own in it. The calls weigh what they cost, or their tokens where
// one has no price; tokens alone follow the share too loosely for blocks to
// show use elsewhere by themselves.
func outsideIn(pts []provider.QuotaPoint, calls []spendCall) outsideUse {
	if len(pts) < 2 || rolls(pts) {
		return outsideUse{}
	}
	slices.SortStableFunc(calls, func(a, b spendCall) int { return a.at.Compare(b.at) })
	weigh := func(c spendCall) float64 { return c.cost }
	priced := !slices.ContainsFunc(calls, func(c spendCall) bool { return !c.priced })
	if !priced {
		weigh = func(c spendCall) float64 { return float64(c.tokens) }
	}
	sts := stretchesOf(pts, calls)
	blocks, away := useBlocks(sts, weigh, blockFall, 0)
	mine := sumBlocks(blocks)
	total := mine.fell + away.fell
	if away.fell < max(outsideLeast, outsidePart*total) {
		if !priced {
			return outsideUse{}
		}
		long, _ := useBlocks(sts, weigh, aloneFall, aloneSpell)
		if own := ownPart(long, false); own > 0 && own < sharedAlone {
			return outsideUse{points: mine.fell * (1 - own), low: true, unclear: mine.fell*own < provider.HoldsFloor}
		}
		return outsideUse{}
	}
	// what use elsewhere would have taken beside magpie's calls at the pace
	// it kept between them
	beside := away.fell * float64(mine.spell) / float64(max(away.spell, time.Minute))
	minor := away.fell+beside <= outsideMinor*total
	own, left := ownPart(blocks, true), mine.fell
	if own == 0 && !minor {
		return outsideUse{unclear: true}
	}
	shared := own > 0 && own < sharedBlocks
	if shared {
		left *= own
	}
	return outsideUse{points: total - left, low: shared || !minor, unclear: left < provider.HoldsFloor}
}

// rolls is whether the window's reset moved along with its readings.
func rolls(pts []provider.QuotaPoint) bool {
	a, b := pts[0].ResetsAt, pts[len(pts)-1].ResetsAt
	return a != nil && b != nil && b.Sub(*a).Abs() > outsideRolls
}

// useBlocks is magpie's use in sts in blocks of a fall of least points and
// a spell of long or more, and away the fall and the time with no call of
// its near: none in the stretch, nor one that ended up to outsideLag before.
func useBlocks(sts []spendStretch, weigh func(spendCall) float64, least float64, long time.Duration) (blocks []useBlock, away useBlock) {
	var busy time.Time // when the calls so far ended
	open := false      // the last block takes more
	for _, st := range sts {
		if len(st.calls) == 0 && st.from.Sub(busy) > outsideLag {
			away.fell += st.fell
			away.spell += st.to.Sub(st.from)
			continue
		}
		b, ended := stretchBlock(st, busy, weigh)
		if len(st.calls) > 0 {
			busy = ended
		}
		if rest := st.to.Sub(st.from) - b.spell; rest > outsideLag {
			away.spell += rest // a still stretch, most of it with no call
		}
		if !open {
			blocks = append(blocks, useBlock{models: map[string]float64{}})
		}
		open = !blocks[len(blocks)-1].add(b, least, long)
	}
	if n := len(blocks); n > 1 && blocks[n-1].fell < least {
		blocks[n-2].add(blocks[n-1], least, long)
		blocks = blocks[:n-1]
	}
	return blocks, away
}

// stretchBlock is st as a block, and when its calls, or those before it
// that ended at busy, ended. Where the share fell the whole stretch is its
// spell, since the fall may be of any part of it.
func stretchBlock(st spendStretch, busy time.Time, weigh func(spendCall) float64) (useBlock, time.Time) {
	b := useBlock{fell: st.fell, models: map[string]float64{}}
	at := st.from
	for _, c := range st.calls {
		w := weigh(c)
		b.weight += w
		b.models[c.model] += w
		if c.end.After(busy) {
			busy = c.end
		}
		if c.at.After(at) {
			at = c.at
		}
		if to := c.end.Add(outsideGap); to.After(at) {
			if to.After(st.to) {
				to = st.to
			}
			b.spell += to.Sub(at)
			at = to
		}
	}
	if st.fell != 0 {
		b.spell = st.to.Sub(st.from)
	}
	return b, busy
}

// add puts o in b, and says whether b then has a fall of least and a spell
// of long.
func (b *useBlock) add(o useBlock, least float64, long time.Duration) bool {
	b.fell += o.fell
	b.weight += o.weight
	b.spell += o.spell
	for m, w := range o.models {
		b.models[m] += w
	}
	return b.fell >= least && b.spell >= long
}

// ownPart is the part of the blocks' fall that magpie's calls made, by the
// upper edge of what a point held in the blocks of each model, or 0 where
// under half of the spend is in blocks with one. Blocks of several models
// have an edge of their own only where mixed allows: a model the vendor
// weighs less puts them there too.
func ownPart(blocks []useBlock, mixed bool) float64 {
	kinds := map[string][]useBlock{}
	for _, b := range blocks {
		kinds[b.model()] = append(kinds[b.model()], b)
	}
	var own, fell, known float64
	for m, bs := range kinds {
		edge := upperEdge(bs)
		if edge == 0 || m == "" && !mixed {
			continue
		}
		sum := sumBlocks(bs)
		own += sum.weight / edge
		fell += sum.fell
		known += sum.weight
	}
	if fell <= 0 || known < sumBlocks(blocks).weight/2 {
		return 0
	}
	return own / fell
}

// upperEdge is what a point held in the dearest blocks of bs, those within
// cleanBand of the top few, or 0 where they are too few to go by.
func upperEdge(bs []useBlock) float64 {
	bs = slices.DeleteFunc(slices.Clone(bs), func(b useBlock) bool { return b.fell <= 0 || b.weight <= 0 })
	if len(bs) < cleanBlocks {
		return 0
	}
	slices.SortFunc(bs, func(a, b useBlock) int { return cmp.Compare(b.ratio(), a.ratio()) })
	top := sumBlocks(bs[:cleanBlocks]).ratio()
	n := len(bs)
	if i := slices.IndexFunc(bs, func(b useBlock) bool { return b.ratio() < cleanBand*top }); i >= 0 {
		n = i
	}
	edge := sumBlocks(bs[:n])
	if n < cleanBlocks || edge.fell < cleanFall {
		return 0
	}
	return edge.ratio()
}

// ownPoints is what is left of used points once o's are taken out, rounded
// as they are told, and those.
func (o outsideUse) ownPoints(used float64) (own, outside float64) {
	outside = math.Round(o.points*10) / 10
	return used - outside, outside
}
