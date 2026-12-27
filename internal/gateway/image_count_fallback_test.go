package gateway

import (
	"io"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
	"testing"

	"github.com/yetone/magpie/internal/provider"
)

func TestImageCountRefusalRetryClassification(t *testing.T) {
	for _, tc := range []struct {
		name   string
		status int
		body   string
		want   bool
		count  bool
	}{
		{"ordinary invalid request", 400, `{"error":{"message":"messages: field required"}}`, false, false},
		{"invalid image format", 400, `{"error":{"message":"unsupported image format"}}`, false, false},
		{"freepi image count cap (#10284)", 400, `{"error":{"message":"FreePi: send images inline as PNG, JPEG, GIF or WebP (at most 16 new images and 64 in total per request)"}}`, true, true},
		{"image count limit", 400, `{"error":{"message":"Maximum images per request is 4"}}`, true, true},
		{"image maximum count wording", 400, `{"error":{"message":"images exceed maximum count of 4"}}`, true, true},
		{"too many images", 400, `{"error":{"message":"too many images in request"}}`, true, true},
		{"chinese image count cap", 400, `{"error":{"message":"单次请求图片数量超过上限，最多支持 10 张图片"}}`, true, true},
		{"image count limit at 422", 422, `{"error":{"message":"at most 16 images per request"}}`, true, true},
		{"image count with context overflow", 400, `{"error":{"message":"at most 16 images. Request exceeds the model context length"}}`, false, false},
		{"generic upstream payload cap", 413, `{"error":{"type":"request_too_large","message":"Request exceeds the maximum size"}}`, false, false},
		{"context overflow", 413, `{"error":{"message":"request exceeds the model context length"}}`, false, false},
	} {
		t.Run(tc.name, func(t *testing.T) {
			if got := retryable(tc.status, []byte(tc.body)); got != tc.want {
				t.Fatalf("retryable(%d, %s) = %v, want %v", tc.status, tc.body, got, tc.want)
			}
			if got := imageCountLimitRefused(tc.status, []byte(tc.body)); got != tc.count {
				t.Fatalf("imageCountLimitRefused(%d, %s) = %v, want %v", tc.status, tc.body, got, tc.count)
			}
		})
	}
}

// #10284: a member's per-request image-count cap (e.g. FreePi's 16 new / 64 total)
// fails over to the next member in the group without cooling the member or
// retrying its sibling keys.
func TestGroupImageCountRefusalFailsOverWithoutCoolingMember(t *testing.T) {
	fresh(t)
	var mu sync.Mutex
	var keys []string
	const freepi400 = `{"error":{"message":"FreePi: send images inline as PNG, JPEG, GIF or WebP (at most 16 new images and 64 in total per request)"}}`
	var callN int
	a := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		io.Copy(io.Discard, r.Body)
		mu.Lock()
		callN++
		n := callN
		keys = append(keys, strings.TrimPrefix(r.Header.Get("Authorization"), "Bearer "))
		mu.Unlock()
		w.Header().Set("Content-Type", "application/json")
		if n == 1 {
			w.WriteHeader(http.StatusBadRequest)
			io.WriteString(w, freepi400)
			return
		}
		io.WriteString(w, `{"choices":[{"message":{"role":"assistant","content":"from-a"},"finish_reason":"stop"}]}`)
	}))
	t.Cleanup(a.Close)
	if err := provider.Save(provider.Provider{ID: "a", Name: "FreePi", Key: "k1", Keys: []provider.KeyAccount{{Name: "Second", Key: "k2"}},
		Chat: a.URL + "/v1", Models: []string{"m"}}); err != nil {
		t.Fatal(err)
	}
	b := &scripted{replies: []reply{{200, "", `{"choices":[{"message":{"role":"assistant","content":"from-b"},"finish_reason":"stop"}]}`}}}
	scriptedOn(t, "b", provider.Chat, b)
	if err := provider.SaveGroup(provider.Group{Name: "G", Members: []string{"a/m", "b/m"}, Routing: provider.Ordered}); err != nil {
		t.Fatal(err)
	}
	s := New()
	req := `{"model":"group/g","messages":[{"role":"user","content":[{"type":"text","text":"read"},{"type":"image_url","image_url":{"url":"data:image/png;base64,AAAA"}}]}]}`
	if code, body := postAs(t, s, "", req); code != 200 || !strings.Contains(body, "from-b") || b.n != 1 {
		t.Fatalf("many-image request did not reach sibling: %d %s (b %d)", code, body, b.n)
	}
	tries := lastRoute(s).Tries
	if len(tries) != 2 || tries[0].Status != 400 || tries[0].Rest != nil && tries[0].Rest.By != "off" {
		t.Fatalf("image-count refusal did not fail over without cooldown: %+v", tries)
	}
	mu.Lock()
	gotKeys := append([]string(nil), keys...)
	mu.Unlock()
	if len(gotKeys) != 1 {
		t.Fatalf("provider a sibling key was also tried: %v", gotKeys)
	}
	// A subsequent request with fewer images still hits member a immediately.
	if code, body := postAs(t, s, "", req); code != 200 || !strings.Contains(body, "from-a") || b.n != 1 {
		t.Fatalf("member a was cooled after image-count refusal: %d %s (b %d)", code, body, b.n)
	}
}
