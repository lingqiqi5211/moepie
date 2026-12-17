package agent

import (
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
	"time"
)

// The relay itself, run here in a real sh over an empty home: it answers
// on its port with what the gateway says, is left running when asked for
// the same place again, moves when Windows' address does, and is gone
// once stopped.
func TestWSLRelayRuns(t *testing.T) {
	if runtime.GOOS != "linux" {
		t.Skip("the relay runs in a Linux distro")
	}
	if _, err := exec.LookPath("setsid"); err != nil {
		t.Skip("no setsid")
	}
	_, socat := exec.LookPath("socat")
	_, perl := exec.LookPath("perl")
	if socat != nil && perl != nil {
		t.Skip("neither socat nor perl")
	}
	serve := func(says string) string {
		s := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) { io.WriteString(w, says) }))
		t.Cleanup(s.Close)
		return strings.TrimPrefix(s.URL, "http://")
	}
	one, two := serve("one"), serve("two")
	l, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	_, port, _ := net.SplitHostPort(l.Addr().String())
	l.Close()
	home := t.TempDir()
	run := func(to string) {
		t.Helper()
		cmd := exec.Command("sh", "-c", wslRelayScript, "sh", port, to, antigravityRelayFile)
		cmd.Env = append(os.Environ(), "HOME="+home)
		if out, err := cmd.CombinedOutput(); err != nil {
			t.Fatalf("to %q: %v %s", to, err, out)
		}
	}
	t.Cleanup(func() { run("") })
	c := &http.Client{Timeout: 5 * time.Second, Transport: &http.Transport{DisableKeepAlives: true}}
	ask := func() string {
		r, err := c.Get("http://127.0.0.1:" + port + "/v1/models")
		if err != nil {
			return ""
		}
		defer r.Body.Close()
		b, _ := io.ReadAll(r.Body)
		return string(b)
	}
	kept := func() string { return readFile(filepath.Join(home, antigravityRelayFile)) }

	run(one)
	if got := ask(); got != "one" {
		t.Fatalf("through the relay: %q", got)
	}
	was := kept()
	if run(one); kept() != was {
		t.Errorf("started again for the same place: %q, was %q", kept(), was)
	}
	run(two)
	if got := ask(); got != "two" || kept() == was {
		t.Errorf("after the address moved: %q (%q)", got, kept())
	}
	run("")
	if got := ask(); got != "" || kept() != "" {
		t.Errorf("stopped, it answers %q (%q)", got, kept())
	}
}
