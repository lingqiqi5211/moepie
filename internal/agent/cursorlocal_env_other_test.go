//go:build !darwin && !windows

package agent

import (
	"os"
	"slices"
	"strings"
	"testing"

	"github.com/yetone/magpie/internal/access"
	"github.com/yetone/magpie/internal/gateway"
)

// Cursor Private Inference's key reaches the user's systemd by systemctl's
// environment, not its command line, which every account reads with ps, and
// the environment.d file with it is the user's alone, one there before too.
func TestCursorLocalKeyOnNoCommandLine(t *testing.T) {
	codexHome(t, "", "")
	t.Setenv("MAGPIE_ADDR", "172.23.80.1:3591")
	setPort(t, 3591)
	if err := access.ConfigureLAN(true, false); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { access.ConfigureLAN(false, false) })
	k := access.LANSecret()
	env := cursorLocalEnv(gateway.URL())
	cmd := importUserEnv(env)
	if args := strings.Join(cmd.Args, " "); strings.Contains(args, k) || !strings.HasSuffix(args, "--user import-environment "+strings.Join(cursorLocalVars, " ")) {
		t.Fatalf("systemctl's command line: %s", args)
	}
	for _, n := range cursorLocalVars {
		if !slices.Contains(cmd.Env, n+"="+env[n]) {
			t.Errorf("systemctl isn't given %s", n)
		}
	}
	if err := setUserEnv(env); err != nil {
		t.Fatal(err)
	}
	p := cursorLocalEnvD()
	if err := os.Chmod(p, 0o644); err != nil {
		t.Fatal(err)
	}
	if err := setUserEnv(env); err != nil {
		t.Fatal(err)
	}
	b, err := os.ReadFile(p)
	if err != nil || !strings.Contains(string(b), cursorLocalVars[1]+"="+env[cursorLocalVars[1]]+"\n") {
		t.Fatalf("%s: %v\n%s", p, err, b)
	}
	if st, err := os.Stat(p); err != nil || st.Mode().Perm() != 0o600 {
		t.Errorf("%s is %v (%v)", p, st.Mode().Perm(), err)
	}
}
