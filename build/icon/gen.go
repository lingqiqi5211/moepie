//go:build ignore

// Icon generator. Everything moepie shows is rendered from the rounded-ear
// cat + soft overlapping glass-arc mark on a 44-unit grid (Scheme 3D).
// Color app icons use moepie's indigo/sky theme palette; macOS menu bar tray
// uses the matching crisp monochrome outline template.
//
//	go run build/icon/gen.go tray internal/gui/tray.png     # 44px black template icon (macOS menu bar)
//	go run build/icon/gen.go app 64 internal/gui/icon.png   # app icon at a given size
//	go run build/icon/gen.go square 512 internal/gui/assets/icons/icon-512.png # full-bleed PWA tile
//	go run build/icon/gen.go win 256 build/windows/icon-256.png # the Windows tile, filling its square
//	go run build/icon/gen.go win-ico internal/gui/icon-windows.ico # it at the tray's sizes, one .ico
//	go run build/icon/gen.go icns build/darwin/magpie.icns  # macOS .icns container
//	make icons                                              # regenerates all of them
package main

import (
	"bytes"
	"encoding/binary"
	"fmt"
	"image"
	"image/color"
	"image/png"
	"math"
	"os"
	"strconv"
)

type pt struct{ x, y float64 }

type rgba struct{ r, g, b, a float64 }

// Scheme 3D geometry on the 44x44 viewBox:
// Outer rounded-ear cat silhouette (9 cubic Beziers, closed).
var catSegments = [][4]pt{
	{{8.2, 18.2}, {7.6, 13.6}, {7.8, 9.2}, {9.8, 7.8}},
	{{9.8, 7.8}, {11.7, 6.5}, {14.5, 8.5}, {17.0, 11.4}},
	{{17.0, 11.4}, {19.6, 10.6}, {24.4, 10.6}, {27.0, 11.4}},
	{{27.0, 11.4}, {29.5, 8.5}, {32.3, 6.5}, {34.2, 7.8}},
	{{34.2, 7.8}, {36.2, 9.2}, {36.4, 13.6}, {35.8, 18.2}},
	{{35.8, 18.2}, {37.2, 20.4}, {38.0, 22.9}, {38.0, 25.4}},
	{{38.0, 25.4}, {38.0, 33.4}, {30.8, 38.8}, {22.0, 38.8}},
	{{22.0, 38.8}, {13.2, 38.8}, {6.0, 33.4}, {6.0, 25.4}},
	{{6.0, 25.4}, {6.0, 22.9}, {6.8, 20.4}, {8.2, 18.2}},
}

// Clipped inner soft glass circle: cx=29.5, cy=27.5, r=12.5.
const (
	haloCX = 29.5
	haloCY = 27.5
	haloR  = 12.5
)

// Inner crescent arc: M 19.6 21.8 A 9.2 9.2 0 0 1 31.0 29.8.
const (
	arcStartX = 19.6
	arcStartY = 21.8
	arcEndX   = 31.0
	arcEndY   = 29.8
	arcR      = 9.2
)

type segBox struct {
	a, b       pt
	dx, dy, l2 float64
	minX, minY float64
	maxX, maxY float64
}

func makeSegBoxes(poly []pt, closed bool) []segBox {
	n := len(poly)
	out := make([]segBox, 0, n)
	add := func(a, b pt) {
		dx, dy := b.x-a.x, b.y-a.y
		out = append(out, segBox{
			a: a, b: b, dx: dx, dy: dy, l2: dx*dx + dy*dy,
			minX: math.Min(a.x, b.x), minY: math.Min(a.y, b.y),
			maxX: math.Max(a.x, b.x), maxY: math.Max(a.y, b.y),
		})
	}
	for i := 1; i < n; i++ {
		add(poly[i-1], poly[i])
	}
	if closed && n > 1 {
		add(poly[n-1], poly[0])
	}
	return out
}

func hitSegs(u, v, halfW float64, segs []segBox) bool {
	h2 := halfW * halfW
	for i := range segs {
		s := &segs[i]
		if u < s.minX-halfW || u > s.maxX+halfW || v < s.minY-halfW || v > s.maxY+halfW {
			continue
		}
		var d2 float64
		if s.l2 == 0 {
			dx, dy := u-s.a.x, v-s.a.y
			d2 = dx*dx + dy*dy
		} else {
			t := ((u-s.a.x)*s.dx + (v-s.a.y)*s.dy) / s.l2
			if t < 0 {
				t = 0
			} else if t > 1 {
				t = 1
			}
			dx, dy := u-(s.a.x+t*s.dx), v-(s.a.y+t*s.dy)
			d2 = dx*dx + dy*dy
		}
		if d2 <= h2 {
			return true
		}
	}
	return false
}

var (
	catPoly                            []pt
	arcPoly                            []pt
	catSegs                            []segBox
	arcSegs                            []segBox
	catMinX, catMinY, catMaxX, catMaxY float64
	arcMinX, arcMinY, arcMaxX, arcMaxY float64
)

func init() {
	catPoly = sampleClosedCubics(catSegments, 16)
	catMinX, catMinY, catMaxX, catMaxY = boundsOf(catPoly)
	catSegs = makeSegBoxes(catPoly, true)

	// Exact circular arc center for M 19.6 21.8 A 9.2 9.2 0 0 1 31.0 29.8
	dx, dy := arcEndX-arcStartX, arcEndY-arcStartY
	chord := math.Hypot(dx, dy)
	h := math.Sqrt(arcR*arcR - (chord/2)*(chord/2))
	mx, my := (arcStartX+arcEndX)/2, (arcStartY+arcEndY)/2
	// Clockwise sweep (sweep=1 in SVG y-down coords) puts center at (-dy/L, +dx/L)
	cx := mx - (dy/chord)*h
	cy := my + (dx/chord)*h
	a0 := math.Atan2(arcStartY-cy, arcStartX-cx)
	a1 := math.Atan2(arcEndY-cy, arcEndX-cx)
	for a1 < a0 {
		a1 += 2 * math.Pi
	}
	const steps = 24
	arcPoly = make([]pt, steps+1)
	for i := 0; i <= steps; i++ {
		a := a0 + (a1-a0)*float64(i)/steps
		arcPoly[i] = pt{cx + arcR*math.Cos(a), cy + arcR*math.Sin(a)}
	}
	arcMinX, arcMinY, arcMaxX, arcMaxY = boundsOf(arcPoly)
	arcSegs = makeSegBoxes(arcPoly, false)
}

func sampleClosedCubics(segs [][4]pt, steps int) []pt {
	out := make([]pt, 0, len(segs)*steps)
	for _, s := range segs {
		for i := 0; i < steps; i++ {
			t := float64(i) / float64(steps)
			m := 1 - t
			x := m*m*m*s[0].x + 3*m*m*t*s[1].x + 3*m*t*t*s[2].x + t*t*t*s[3].x
			y := m*m*m*s[0].y + 3*m*m*t*s[1].y + 3*m*t*t*s[2].y + t*t*t*s[3].y
			out = append(out, pt{x, y})
		}
	}
	return out
}

func boundsOf(ps []pt) (minX, minY, maxX, maxY float64) {
	minX, minY = math.Inf(1), math.Inf(1)
	maxX, maxY = math.Inf(-1), math.Inf(-1)
	for _, p := range ps {
		if p.x < minX {
			minX = p.x
		}
		if p.y < minY {
			minY = p.y
		}
		if p.x > maxX {
			maxX = p.x
		}
		if p.y > maxY {
			maxY = p.y
		}
	}
	return
}

func main() {
	var img image.Image
	switch {
	case len(os.Args) == 3 && os.Args[1] == "tray":
		img = tray()
	case len(os.Args) == 4 && os.Args[1] == "glyph":
		n, _ := strconv.Atoi(os.Args[2])
		img = glyph(n)
	case len(os.Args) == 4 && (os.Args[1] == "app" || os.Args[1] == "app-dark"):
		n, _ := strconv.Atoi(os.Args[2])
		img = app(n, os.Args[1] == "app-dark")
	case len(os.Args) == 4 && os.Args[1] == "square":
		n, _ := strconv.Atoi(os.Args[2])
		img = tile(n, 0, 0, false)
	case len(os.Args) == 4 && os.Args[1] == "win":
		n, _ := strconv.Atoi(os.Args[2])
		img = win(n)
	case len(os.Args) == 3 && os.Args[1] == "win-ico":
		if err := winICO(os.Args[2], trayICOSizes); err != nil {
			fmt.Fprintln(os.Stderr, err)
			os.Exit(1)
		}
		return
	case len(os.Args) == 3 && os.Args[1] == "icns":
		if err := macICNS(os.Args[2]); err != nil {
			fmt.Fprintln(os.Stderr, err)
			os.Exit(1)
		}
		return
	default:
		fmt.Fprintln(os.Stderr, "usage: gen.go tray <out.png> | gen.go app|app-dark|square|win|glyph <size> <out.png> | gen.go win-ico <out.ico> | gen.go icns <out.icns>")
		os.Exit(2)
	}
	f, err := os.Create(os.Args[len(os.Args)-1])
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
	defer f.Close()
	if err := png.Encode(f, img); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
}

// tray draws the monochrome airy outline silhouette as a macOS template image
// (black + alpha), sized to stay cleanly inside 36px (18pt) with side clearance.
func tray() image.Image {
	const S = 44
	const k = 0.88
	ox := S/2.0 - 22.0*k
	oy := S/2.0 - 23.0*k
	const ss = 8
	const per = 1.0 / float64(ss*ss)
	img := image.NewNRGBA(image.Rect(0, 0, S, S))
	const halfCat = 3.2 / 2.0
	const halfArc = 2.8 / 2.0
	for y := 0; y < S; y++ {
		for x := 0; x < S; x++ {
			var hit float64
			for sy := 0; sy < ss; sy++ {
				for sx := 0; sx < ss; sx++ {
					u := (float64(x) + (float64(sx)+0.5)/float64(ss) - ox) / k
					v := (float64(y) + (float64(sy)+0.5)/float64(ss) - oy) / k
					if hitSegs(u, v, halfCat, catSegs) || hitSegs(u, v, halfArc, arcSegs) {
						hit += per
					}
				}
			}
			if hit > 0 {
				img.SetNRGBA(x, y, color.NRGBA{0, 0, 0, clamp8(hit * 255)})
			}
		}
	}
	return img
}

// macICNS writes a standard Apple .icns file with PNG payloads at all
// macOS standard and @2x icon sizes.
func macICNS(out string) error {
	entries := []struct {
		tag  string
		size int
	}{
		{"icp4", 16},
		{"icp5", 32},
		{"ic11", 32},
		{"ic12", 64},
		{"ic07", 128},
		{"ic13", 256},
		{"ic08", 256},
		{"ic14", 512},
		{"ic09", 512},
		{"ic10", 1024},
	}
	cache := map[int][]byte{}
	var body bytes.Buffer
	be := binary.BigEndian
	for _, e := range entries {
		p, ok := cache[e.size]
		if !ok {
			var b bytes.Buffer
			if err := png.Encode(&b, app(e.size, false)); err != nil {
				return err
			}
			p = b.Bytes()
			cache[e.size] = p
		}
		body.WriteString(e.tag)
		body.Write(be.AppendUint32(nil, uint32(8+len(p))))
		body.Write(p)
	}
	var icns bytes.Buffer
	icns.WriteString("icns")
	icns.Write(be.AppendUint32(nil, uint32(8+body.Len())))
	icns.Write(body.Bytes())
	return os.WriteFile(out, icns.Bytes(), 0o644)
}

// glyph draws the full-color Scheme 3D mark on a transparent canvas, sized to
// match app() on its tile (used by build/darwin/AppIcon.icon).
func glyph(n int) image.Image {
	S := float64(n)
	k := S * 0.8 / 44.0
	ox := S/2.0 - 22.0*k
	oy := S/2.0 - 23.0*k
	ss := 3
	if n <= 128 {
		ss = 6
	}
	img := image.NewNRGBA(image.Rect(0, 0, n, n))
	for y := 0; y < n; y++ {
		for x := 0; x < n; x++ {
			var pr, pg, pb, pa float64
			for sy := 0; sy < ss; sy++ {
				for sx := 0; sx < ss; sx++ {
					u := (float64(x) + (float64(sx)+0.5)/float64(ss) - ox) / k
					v := (float64(y) + (float64(sy)+0.5)/float64(ss) - oy) / k
					c := sampleMark(u, v, false, n)
					pr += c.r * c.a
					pg += c.g * c.a
					pb += c.b * c.a
					pa += c.a
				}
			}
			inv := 1.0 / float64(ss*ss)
			pa *= inv
			if pa <= 0 {
				continue
			}
			pr = pr * inv / pa
			pg = pg * inv / pa
			pb = pb * inv / pa
			img.SetNRGBA(x, y, color.NRGBA{clamp8(pr), clamp8(pg), clamp8(pb), clamp8(pa * 255)})
		}
	}
	return img
}

// app draws a rounded square tile on macOS's icon grid (80% of canvas).
func app(n int, dark bool) image.Image {
	S := float64(n)
	inset := S * 0.1
	return tile(n, inset, (S-2*inset)*0.225, dark)
}

// win fills the square tile as Windows expects in taskbar, tray, and Start.
func win(n int) image.Image {
	inset := float64(n / 32)
	return tile(n, inset, (float64(n)-2*inset)*0.2, false)
}

// tile draws the rounded square tile with the full-color Scheme 3D mark on it.
func tile(n int, inset, radius float64, dark bool) image.Image {
	S := float64(n)
	side := S - 2*inset
	k := side * 0.88 / 44.0
	ox := inset + side/2.0 - 22.0*k
	oy := inset + side/2.0 - 23.0*k
	ss := 3
	if n <= 128 {
		ss = 6
	}
	if n <= 48 {
		ss = 8
	}
	bgTop := rgba{255, 255, 255, 1}
	bgBot := rgba{241, 241, 246, 1}
	if dark {
		bgTop = rgba{42, 42, 49, 1}
		bgBot = rgba{26, 26, 30, 1}
	}
	img := image.NewNRGBA(image.Rect(0, 0, n, n))
	for y := 0; y < n; y++ {
		for x := 0; x < n; x++ {
			var pr, pg, pb, pa float64
			for sy := 0; sy < ss; sy++ {
				for sx := 0; sx < ss; sx++ {
					fx := float64(x) + (float64(sx)+0.5)/float64(ss)
					fy := float64(y) + (float64(sy)+0.5)/float64(ss)
					if !roundRect(fx, fy, inset, inset, side, side, radius) {
						continue
					}
					t := math.Max(0, math.Min(1, (fy-inset)/side))
					bg := lerpColor(bgTop, bgBot, t)
					u := (fx - ox) / k
					v := (fy - oy) / k
					mark := sampleMark(u, v, dark, n)
					out := over(mark, bg)
					pr += out.r
					pg += out.g
					pb += out.b
					pa += 1
				}
			}
			if pa == 0 {
				continue
			}
			r := pr / pa
			g := pg / pa
			b := pb / pa
			a := pa / float64(ss*ss)
			img.SetNRGBA(x, y, color.NRGBA{clamp8(r), clamp8(g), clamp8(b), clamp8(a * 255)})
		}
	}
	return img
}

// sampleMark evaluates Scheme 3D at viewBox point (u, v) and returns straight RGBA.
func sampleMark(u, v float64, dark bool, pxSize int) rgba {
	// Slightly thicken strokes at tiny icon sizes so 16-32px stays crisp.
	catStroke := 2.9
	arcStroke := 2.4
	if pxSize <= 32 {
		catStroke = 3.5
		arcStroke = 2.9
	} else if pxSize <= 48 {
		catStroke = 3.2
		arcStroke = 2.6
	}

	// Quick bounding reject.
	pad := catStroke/2.0 + 1.0
	if u < catMinX-pad || u > catMaxX+pad || v < catMinY-pad || v > catMaxY+pad {
		return rgba{}
	}

	s1 := rgba{79, 70, 229, 1}  // #4f46e5
	s2 := rgba{124, 58, 237, 1} // #7c3aed
	b1 := rgba{14, 165, 233, 1} // #0ea5e9
	b2 := rgba{99, 102, 241, 1} // #6366f1
	tint := rgba{79, 70, 229, 0.08}
	haloAlpha := 0.26
	if dark {
		s1 = rgba{165, 180, 252, 1} // #a5b4fc
		s2 = rgba{196, 181, 253, 1} // #c4b5fd
		b1 = rgba{125, 211, 252, 1} // #7dd3fc
		b2 = rgba{165, 180, 252, 1} // #a5b4fc
		tint = rgba{165, 180, 252, 0.12}
		haloAlpha = 0.34
	}

	var cur rgba

	// 1 & 2. Soft glass interior + clipped overlapping halo circle.
	if pointInPoly(u, v, catPoly) {
		cur = over(tint, cur)
		if math.Hypot(u-haloCX, v-haloCY) <= haloR {
			gt := diagT(u, v, haloCX-haloR, haloCY-haloR, haloCX+haloR, haloCY+haloR)
			hc := lerpColor(b1, b2, gt)
			hc.a = haloAlpha
			cur = over(hc, cur)
		}
	}

	// 3. Smooth rounded-ear cat outline stroke.
	if hitSegs(u, v, catStroke/2.0, catSegs) {
		gt := diagT(u, v, catMinX, catMinY, catMaxX, catMaxY)
		sc := lerpColor(s1, s2, gt)
		cur = over(sc, cur)
	}

	// 4. Inner crescent arc stroke.
	if hitSegs(u, v, arcStroke/2.0, arcSegs) {
		gt := diagT(u, v, arcMinX, arcMinY, arcMaxX, arcMaxY)
		ac := lerpColor(b1, b2, gt)
		cur = over(ac, cur)
	}

	return cur
}

func diagT(u, v, minX, minY, maxX, maxY float64) float64 {
	nx := (u - minX) / (maxX - minX)
	ny := (v - minY) / (maxY - minY)
	t := 0.5 * (nx + ny)
	if t < 0 {
		return 0
	}
	if t > 1 {
		return 1
	}
	return t
}

func lerpColor(a, b rgba, t float64) rgba {
	return rgba{
		r: a.r*(1-t) + b.r*t,
		g: a.g*(1-t) + b.g*t,
		b: a.b*(1-t) + b.b*t,
		a: a.a*(1-t) + b.a*t,
	}
}

// over composites straight-alpha fg over straight-alpha bg.
func over(fg, bg rgba) rgba {
	if fg.a <= 0 {
		return bg
	}
	if fg.a >= 1 || bg.a <= 0 {
		return fg
	}
	outA := fg.a + bg.a*(1-fg.a)
	return rgba{
		r: (fg.r*fg.a + bg.r*bg.a*(1-fg.a)) / outA,
		g: (fg.g*fg.a + bg.g*bg.a*(1-fg.a)) / outA,
		b: (fg.b*fg.a + bg.b*bg.a*(1-fg.a)) / outA,
		a: outA,
	}
}

func clamp8(v float64) uint8 {
	if v <= 0 {
		return 0
	}
	if v >= 255 {
		return 255
	}
	return uint8(v + 0.5)
}

func pointInPoly(u, v float64, poly []pt) bool {
	inside := false
	j := len(poly) - 1
	for i := 0; i < len(poly); i++ {
		yi, yj := poly[i].y, poly[j].y
		if (yi > v) != (yj > v) {
			x := poly[i].x + (v-yi)*(poly[j].x-poly[i].x)/(yj-yi)
			if u < x {
				inside = !inside
			}
		}
		j = i
	}
	return inside
}

// trayICOSizes are the sizes Windows asks a tray icon for (SM_CXSMICON).
var trayICOSizes = []int{16, 20, 24, 32, 40, 48, 64}

// winICO writes win's tile at each size into one .ico, each image a PNG.
func winICO(out string, sizes []int) error {
	var pngs [][]byte
	for _, n := range sizes {
		var b bytes.Buffer
		if err := png.Encode(&b, win(n)); err != nil {
			return err
		}
		pngs = append(pngs, b.Bytes())
	}
	var ico bytes.Buffer
	le := binary.LittleEndian
	ico.Write(le.AppendUint16(le.AppendUint16(le.AppendUint16(nil, 0), 1), uint16(len(sizes))))
	at := 6 + 16*len(sizes)
	for i, n := range sizes {
		d := byte(n)
		if n >= 256 {
			d = 0
		}
		e := []byte{d, d, 0, 0}
		e = le.AppendUint16(e, 1)  // planes
		e = le.AppendUint16(e, 32) // bits per pixel
		e = le.AppendUint32(e, uint32(len(pngs[i])))
		e = le.AppendUint32(e, uint32(at))
		ico.Write(e)
		at += len(pngs[i])
	}
	for _, p := range pngs {
		ico.Write(p)
	}
	return os.WriteFile(out, ico.Bytes(), 0o644)
}

// roundRect is a rounded square: true inside it.
func roundRect(px, py, x, y, w, h, r float64) bool {
	if px < x || py < y || px > x+w || py > y+h {
		return false
	}
	cx := math.Max(x+r, math.Min(px, x+w-r))
	cy := math.Max(y+r, math.Min(py, y+h-r))
	return math.Hypot(px-cx, py-cy) <= r
}
