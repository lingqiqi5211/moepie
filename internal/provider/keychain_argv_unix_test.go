//go:build !windows

package provider

import (
	"context"
	"encoding/base64"
	"encoding/hex"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/yetone/magpie/internal/testenv"
)

// A sign-in magpie writes to the keychain is never on `security`'s command
// line, which any process on the machine reads (ps): Claude Code's and
// Codex's go on `security -i`'s standard input, and come back byte for
// byte, quotes, backslashes and $(…) included. One too long for the line
// security reads goes on osascript's. Fakes on PATH log their command
// lines; TestLongSignInInARealKeychain runs the real ones.
func TestKeychainSignInsAreNotOnTheCommandLine(t *testing.T) {
	shellFakes(t)
	home := claudeHome(t)
	t.Setenv("CLAUDE_CONFIG_DIR", "")
	bin := filepath.Join(home, "bin")
	os.MkdirAll(bin, 0o755)
	argv, item := filepath.Join(bin, "argv"), filepath.Join(bin, "item")
	updates := filepath.Join(bin, "updates") // what each add was told of -U
	testenv.Program(t, filepath.Join(bin, "security"), `#!/bin/sh
printf '%s\n' "$*" >> '`+argv+`'
[ "$1" = -i ] && { read -r l; eval "set -- $l"; }
case "$1" in
add-generic-password)
	echo "$2" >> '`+updates+`'
	while [ $# -gt 0 ]; do
		if [ "$1" = -w ]; then printf '%s' "$2" > '`+item+`'; fi
		shift
	done ;;
*) exit 1 ;;
esac
`)
	t.Setenv("PATH", bin+string(os.PathListSeparator)+os.Getenv("PATH"))
	odd := `REFRESH-SECRET 'q' "d" \b $(id) ` + "`id`" + ` ;|&<>*?[]{}!#~^`
	check := func(what, want string) {
		t.Helper()
		got, _ := os.ReadFile(item)
		if string(got) != want {
			t.Fatalf("%s: the keychain got %q, want %q", what, got, want)
		}
		line, _ := os.ReadFile(argv)
		if strings.Contains(string(line), "SECRET") {
			t.Fatalf("%s: the secret was on the command line: %s", what, line)
		}
		os.Remove(item)
		os.Remove(argv)
	}

	c := claudeCredentials{OAuth: claudeAuth{AccessToken: "at", RefreshToken: odd, SubscriptionType: "max"}}
	if err := writeClaudeCredential(claudeCredentialLocation{keychain: true, account: "tester"}, c); err != nil {
		t.Fatal(err)
	}
	got, _ := os.ReadFile(item)
	if back, ok := parseClaudeCredentials(got); !ok || back.OAuth.RefreshToken != odd {
		t.Fatalf("Claude Code's sign-in came back as %q", got)
	}
	check("Claude Code", string(got))

	k := securityKeychain{}
	codex := `{"tokens":{"refresh_token":"` + strings.ReplaceAll(odd, `"`, `\"`) + `"}}`
	if err := k.Put(codexKeychainService, "cli|x", []byte(codex)); err != nil {
		t.Fatal(err)
	}
	check("Codex", codex)

	// a real Codex sign-in is ~4KB compact; one past what the line holds
	// goes on osascript's standard input (securityPutLong, #9894)
	long := "SECRET" + strings.Repeat("x", 4200) + "\né"
	status, tries := filepath.Join(bin, "status"), filepath.Join(bin, "tries")
	script := func(first string) {
		t.Helper()
		os.WriteFile(status, []byte(first), 0o600)
		os.Remove(tries)
	}
	testenv.Program(t, filepath.Join(bin, "osascript"), `#!/bin/sh
printf 'osascript %s\n' "$*" >> '`+argv+`'
in=$(cat)
echo try >> '`+tries+`'
if [ -s '`+status+`' ] && [ "$(wc -l < '`+tries+`')" -eq 1 ]; then cat '`+status+`'; exit 0; fi
printf '%s' "$in" | sed -n 's/.*"secret":"\([^"]*\)".*/\1/p' | base64 -d > '`+item+`'
echo 0
`)
	put := func() error { return k.Put(codexKeychainService, "cli|x", []byte(long)) }
	os.Remove(updates)
	script("")
	if err := put(); err != nil {
		t.Fatal(err)
	}
	check("a long one", long)

	// agy's too, base64-encoded behind go-keyring's prefix
	script("")
	if err := (agyMacKeychain{user: "me"}).Write(context.Background(), long); err != nil {
		t.Fatal(err)
	}
	if got, _ := os.ReadFile(argv); string(got) != "osascript -l JavaScript -\n" {
		t.Fatalf("agy's long sign-in ran %.200q", got)
	}
	check("agy's long one", "go-keyring-base64:"+base64.StdEncoding.EncodeToString([]byte(long)))
	os.Remove(updates)

	// no item yet: security makes it, holding no sign-in, and only if there
	// is still none (no -U)
	script("-25300\n")
	if err := put(); err != nil {
		t.Fatal(err)
	}
	if got, _ := os.ReadFile(argv); string(got) != "osascript -l JavaScript -\n-i\nosascript -l JavaScript -\n" {
		t.Fatalf("a new long one ran %q", got)
	}
	if got, _ := os.ReadFile(updates); string(got) != "-s\n" {
		t.Fatalf("the new item was added with %q first, want no -U", got)
	}
	check("a new long one", long)

	// refused, as with the keychain locked: said, and not tried again on a
	// command line, which would only be refused too
	script("-25308\n")
	if err := put(); err == nil {
		t.Fatal("a refused write was taken for written")
	}
	check("a refused one", "")

	// osascript can't run here: the renewed sign-in is still kept
	testenv.Program(t, filepath.Join(bin, "osascript"), "#!/bin/sh\nexit 1\n")
	if err := put(); err != nil {
		t.Fatal(err)
	}
	if got, _ := os.ReadFile(item); string(got) != long {
		t.Fatalf("with no osascript, a long sign-in was not written: %d bytes", len(got))
	}
}

// TestSecurityInteractiveStderrAndLongCreate verifies that `security -i`
// ignores benign runtime warnings, fails and redacts raw/escaped/truncated
// structured JSON credentials on real keychain errors when exiting 0, and
// preserves the first item-creation error when a long-secret retry or its
// direct fallback still fails.
func TestSecurityInteractiveStderrAndLongCreate(t *testing.T) {
	bin := t.TempDir()
	tries := filepath.Join(bin, "tries")
	testenv.Program(t, filepath.Join(bin, "security"), `#!/bin/sh
if [ "$1" = "-i" ]; then
	line=$(cat)
	case "$FAKE_SEC_MODE" in
	benign)
		echo 'objc[123]: Class Foo is implemented in both /a and /b' >&2
		exit 0
		;;
	refused)
		echo "security: SecKeychainAddGenericPassword: User canceled the operation. $line" >&2
		exit 0
		;;
	refused-escaped)
		arg=${line##* -w }
		echo "security: SecKeychainAddGenericPassword: bad secret $arg" >&2
		exit 0
		;;
	refused-truncated)
		printf 'security: SecKeychainAddGenericPassword failed: %.70s\n' "$line" >&2
		exit 0
		;;
	locked)
		echo 'security: SecKeychainAddGenericPassword: User interaction is not allowed.' >&2
		exit 0
		;;
	duplicate)
		echo 'security: SecKeychainAddGenericPassword: The specified item already exists in the keychain.' >&2
		exit 0
		;;
	esac
	exit 0
fi
case "$FAKE_SEC_DIRECT" in
fail)
	echo 'security: SecKeychainAddGenericPassword: direct fallback refused.' >&2
	exit 1
	;;
esac
exit 0
`)
	testenv.Program(t, filepath.Join(bin, "osascript"), `#!/bin/sh
cat >/dev/null
echo try >> '`+tries+`'
case "$FAKE_OSA_MODE" in
always-missing)
	echo -25300
	;;
create-then-ok)
	if [ "$(wc -l < '`+tries+`')" -eq 1 ]; then echo -25300; else echo 0; fi
	;;
create-then-crash)
	if [ "$(wc -l < '`+tries+`')" -eq 1 ]; then echo -25300; else exit 1; fi
	;;
*)
	echo 0
	;;
esac
`)
	t.Setenv("PATH", bin+string(os.PathListSeparator)+os.Getenv("PATH"))

	secret := `{"claudeAiOauth":{"accessToken":"AT-SECRET-111","refreshToken":"RT-SECRET-222"}}`
	t.Setenv("FAKE_SEC_MODE", "benign")
	if _, err := securityAdd(keychainWait, "svc", "acct", secret); err != nil {
		t.Fatalf("benign stderr warning failed securityAdd: %v", err)
	}

	for _, mode := range []string{"refused", "refused-escaped", "refused-truncated"} {
		t.Setenv("FAKE_SEC_MODE", mode)
		out, err := securityAdd(keychainWait, "svc", "acct", secret)
		if err == nil {
			t.Fatalf("%s: real keychain error on exit 0 succeeded", mode)
		}
		combined := string(out) + "\n" + err.Error()
		for _, leak := range []string{"AT-SECRET-111", "RT-SECRET-222", "claudeAiOauth", `\"refreshToken\"`} {
			if strings.Contains(combined, leak) {
				t.Fatalf("%s: credential fragment %q leaked: out=%q err=%v", mode, leak, out, err)
			}
		}
	}
	hexSecret := hex.EncodeToString([]byte(secret))
	if got := redactSecurityText("err: "+hexSecret+" / "+strings.ToUpper(hexSecret), secret); strings.Contains(strings.ToLower(got), hexSecret) {
		t.Fatalf("hex-encoded secret leaked: %q", got)
	}

	// Long entry, first creation fails (locked) and retry still returns -25300:
	// preserve the creation error so callers can diagnose why it failed.
	long := `{"token":{"refresh_token":"LONG-RT-SECRET","pad":"` + strings.Repeat("a", 4200) + `"}}`
	os.Remove(tries)
	t.Setenv("FAKE_OSA_MODE", "always-missing")
	t.Setenv("FAKE_SEC_MODE", "locked")
	out, err := securityAdd(keychainWait, "svc", "acct", long)
	if err == nil || !strings.Contains(err.Error(), "-25300") || !strings.Contains(err.Error(), "User interaction is not allowed") {
		t.Fatalf("long create failure did not preserve creation error: out=%q err=%v", out, err)
	}
	os.Remove(tries)
	if err := (agyMacKeychain{user: agyKeyUser}).Write(context.Background(), long); err == nil || !strings.Contains(err.Error(), "locked or disallows interaction") {
		t.Fatalf("agyMacKeychain.Write did not surface locked creation error: %v", err)
	}

	// Long entry, first creation fails (locked), second osascript crashes, and
	// direct argv fallback also fails: preserve the creation diagnostic.
	os.Remove(tries)
	t.Setenv("FAKE_OSA_MODE", "create-then-crash")
	t.Setenv("FAKE_SEC_MODE", "locked")
	t.Setenv("FAKE_SEC_DIRECT", "fail")
	out, err = securityAdd(keychainWait, "svc", "acct", long)
	if err == nil || !strings.Contains(err.Error(), "User interaction is not allowed") || !strings.Contains(string(out), "User interaction is not allowed") {
		t.Fatalf("direct fallback failure did not preserve creation diagnostic: out=%q err=%v", out, err)
	}
	if strings.Contains(string(out)+err.Error(), "LONG-RT-SECRET") {
		t.Fatalf("direct fallback failure leaked secret: out=%q err=%v", out, err)
	}

	// Same path when direct argv fallback succeeds: first creation error is ignored.
	os.Remove(tries)
	t.Setenv("FAKE_SEC_DIRECT", "")
	if _, err := securityAdd(keychainWait, "svc", "acct", long); err != nil {
		t.Fatalf("direct fallback success returned error: %v", err)
	}

	// Long entry, benign stderr warning during first creation: succeeds on retry.
	os.Remove(tries)
	t.Setenv("FAKE_OSA_MODE", "create-then-ok")
	t.Setenv("FAKE_SEC_MODE", "benign")
	if _, err := securityAdd(keychainWait, "svc", "acct", long); err != nil {
		t.Fatalf("long create with benign warning failed: %v", err)
	}

	// Long entry, concurrent duplicate on create but second replace succeeds.
	os.Remove(tries)
	t.Setenv("FAKE_OSA_MODE", "create-then-ok")
	t.Setenv("FAKE_SEC_MODE", "duplicate")
	if _, err := securityAdd(keychainWait, "svc", "acct", long); err != nil {
		t.Fatalf("long create race failed though retry succeeded: %v", err)
	}
}
