//go:build darwin

package agent

import (
	"errors"
	"slices"
	"strings"
	"testing"

	"github.com/yetone/magpie/internal/access"
	"github.com/yetone/magpie/internal/gateway"
)

// While a secret key is given (e.g. a sharing key), Cursor Private Inference's
// goes to launchd without launchctl, whose command line every account reads
// with ps, and no error has it in it. The name magpie gives otherwise, no
// secret, goes by launchctl as it did.
func TestCursorLocalKeyOnNoCommandLine(t *testing.T) {
	codexHome(t, "", "")
	t.Setenv("MAGPIE_ADDR", "")
	setPort(t, 3591)
	var ran [][]string
	quiet := map[string]string{}
	var fail error
	set := func(env map[string]string) error {
		ran, quiet = nil, map[string]string{}
		return setSessionEnv(env, func(args ...string) ([]byte, error) {
			ran = append(ran, args)
			return nil, fail
		}, func(k, v string) error { quiet[k] = v; return fail })
	}
	url, name := cursorLocalVars[0], cursorLocalVars[1]

	plain := cursorLocalEnv(gateway.URL())
	if err := set(plain); err != nil {
		t.Fatal(err)
	}
	if len(quiet) != 0 || !slices.EqualFunc(ran, [][]string{{"setenv", url, plain[url]}, {"setenv", name, gateway.TokenFor(CursorLocalID)}}, slices.Equal[[]string]) {
		t.Fatalf("no key asked: launchctl %v, quietly %v", ran, quiet)
	}

	t.Setenv("MAGPIE_ADDR", "172.23.80.1:3591")
	if err := access.ConfigureLAN(true, false); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { access.ConfigureLAN(false, false) })
	k := access.LANSecret()
	env := cursorLocalEnv(gateway.URL())
	if !strings.Contains(env[name], k) {
		t.Fatalf("the key is %q, want the sharing key", env[name])
	}
	if err := set(env); err != nil {
		t.Fatal(err)
	}
	if len(ran) != 0 || quiet[name] != env[name] || quiet[url] != env[url] {
		t.Fatalf("a key asked: launchctl %v, quietly %v", ran, quiet)
	}
	fail = errors.New("no")
	if err := set(env); err == nil || strings.Contains(err.Error(), k) {
		t.Fatalf("a failure says the key: %v", err)
	}
	if err := set(nil); err == nil || len(ran) != 1 || ran[0][0] != "unsetenv" {
		t.Fatalf("unset: %v, launchctl %v", err, ran)
	}
}
