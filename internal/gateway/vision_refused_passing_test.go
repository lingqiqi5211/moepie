package gateway

import (
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"github.com/yetone/magpie/internal/provider"
)

// openCodeRenderer is OpenCode Go's 400 for an image to a model that takes
// them, gone four minutes later (#42).
const openCodeRenderer = `{"error":{"message":"Upstream request failed: [400] multimodal input is not supported by this chat renderer","type":"server_error"}}`

// see sets whether the upstream turns images away.
func (u *sightUp) see(sees bool) {
	u.mu.Lock()
	u.blind = !sees
	u.mu.Unlock()
}

// sightRested ends the time pid/model is taken for text-only, its count kept.
func sightRested(t *testing.T, s *Server, ref string) {
	t.Helper()
	v, ok := s.blind.Load(ref)
	if !ok {
		t.Fatalf("%s isn't marked as having turned an image away", ref)
	}
	r := v.(sightRefusal)
	r.until = time.Now().Add(-time.Second)
	s.blind.Store(ref, r)
}

func askImage(t *testing.T, s *Server, model string) {
	t.Helper()
	tc := imageTurns(model)[0]
	rec := httptest.NewRecorder()
	s.Handler().ServeHTTP(rec, httptest.NewRequest("POST", tc.path, strings.NewReader(tc.body)))
	if rec.Code != 200 {
		t.Fatalf("%s: %d %s", model, rec.Code, rec.Body.String())
	}
}

// The model magpie would pick to describe images is the one that turned
// the image away: another describes it, and once the vendor's fault has
// passed the model is sent images again, not its own descriptions until
// magpie restarts (#42).
func TestModelThatTurnedAnImageAwayDoesNotDescribeItsOwn(t *testing.T) {
	if !imageRefused(400, []byte(openCodeRenderer)) {
		t.Fatal("OpenCode Go's 400 isn't read as an image turned away")
	}
	for _, asked := range []string{"pa/DeepSeek-V4.1-Flash", "group/g"} {
		t.Run(asked, func(t *testing.T) {
			const ref = "pa/DeepSeek-V4.1-Flash"
			s, pa, _, _ := sameModelTwice(t, "")
			if err := provider.SaveGroup(provider.Group{ID: "g", Name: "G", Members: []string{ref}, Routing: provider.Ordered}); err != nil {
				t.Fatal(err)
			}
			if m := AutoVision(); m != ref {
				t.Fatalf("AutoVision = %q, so this doesn't have the model describe its own image", m)
			}
			askImage(t, s, asked)
			pa.see(true)
			askImage(t, s, asked)
			got := pa.sent()
			if len(got) != 3 {
				t.Fatalf("asked %d times, want the image, then it described twice: %q", len(got), got)
			}
			for _, b := range got[1:] {
				if strings.Contains(b, "aGVsbG8=") || strings.Contains(b, ref+" describes it") || !strings.Contains(b, "describes it") {
					t.Fatalf("sent %s", b)
				}
			}
			sightRested(t, s, ref)
			askImage(t, s, asked)
			if got = pa.sent(); len(got) != 4 || !strings.Contains(got[3], "aGVsbG8=") {
				t.Fatalf("not sent the image again: %q", got[3:])
			}
			if _, ok := s.blind.Load(ref); ok {
				t.Fatal("still marked, having taken an image")
			}
		})
	}
}

// With no other model that sees, the next image goes to the model itself,
// a group's only member too, and its taking it ends the mark at once.
func TestOnlyModelThatSeesIsAskedAgain(t *testing.T) {
	for _, asked := range []string{"pa/DeepSeek-V4.1-Flash", "group/g"} {
		t.Run(asked, func(t *testing.T) {
			const ref = "pa/DeepSeek-V4.1-Flash"
			s, pa, _, _ := sameModelTwice(t, "")
			for _, id := range []string{"pb", "v"} {
				if err := provider.Delete(id); err != nil {
					t.Fatal(err)
				}
			}
			if err := provider.SaveGroup(provider.Group{ID: "g", Name: "G", Members: []string{ref}, Routing: provider.Ordered}); err != nil {
				t.Fatal(err)
			}
			s.refuseSight("pa", "DeepSeek-V4.1-Flash")
			pa.see(true)
			askImage(t, s, asked)
			if got := pa.sent(); len(got) != 1 || !strings.Contains(got[0], "aGVsbG8=") {
				t.Fatalf("sent %q, want the image", got)
			}
			if s.sightRefused("pa", "DeepSeek-V4.1-Flash") {
				t.Fatal("still taken for text-only, having taken an image")
			}
		})
	}
}

// A text-only model is asked less and less often.
func TestSightRefusedRestsLongerEachTime(t *testing.T) {
	s := &Server{}
	for i, want := range []time.Duration{10 * time.Minute, 20 * time.Minute, 40 * time.Minute} {
		s.refuseSight("p", "m")
		v, _ := s.blind.Load("p/m")
		if r := v.(sightRefusal); r.rest != want || !s.sightRefused("p", "m") {
			t.Fatalf("refusal %d rests %s, want %s", i+1, r.rest, want)
		}
		sightRested(t, s, "p/m")
		if s.sightRefused("p", "m") {
			t.Fatal("still text-only past its time")
		}
	}
	for range 20 {
		s.refuseSight("p", "m")
	}
	v, _ := s.blind.Load("p/m")
	if r := v.(sightRefusal); r.rest != sightRestMost {
		t.Fatalf("rests %s at most, want %s", r.rest, sightRestMost)
	}
	s.sightTaken("p", "m", func() bool { return false })
	if !s.sightRefused("p", "m") {
		t.Fatal("a request with no image said it sees")
	}
	s.sightTaken("p", "m", func() bool { return true })
	if s.sightRefused("p", "m") {
		t.Fatal("text-only, having taken an image")
	}
}
