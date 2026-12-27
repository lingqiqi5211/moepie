//go:build !windows

package provider

import (
	"context"
	"encoding/base64"
	"encoding/hex"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/yetone/magpie/internal/testenv"
)

// TestAgyMacKeychainStatReadHexAndCancel exercises agyMacKeychain against a
// fake `security` binary on PATH (never touching a real macOS keychain).
func TestAgyMacKeychainStatReadHexAndCancel(t *testing.T) {
	bin := t.TempDir()
	rawJSON := `{"token":{"access_token":"tok-1","refresh_token":"rt-1"},"auth_method":"consumer","id_token_email":"a@x.com"}`
	b64 := "go-keyring-base64:" + base64.StdEncoding.EncodeToString([]byte(rawJSON))
	hexed := hex.EncodeToString([]byte(b64 + "\n"))

	script := `#!/bin/sh
case "$FAKE_AGY_SEC" in
missing) exit 44 ;;
refused) exit 51 ;;
hang) exec /bin/sleep 30 ;;
esac
for a in "$@"; do
  if [ "$a" = "-w" ]; then
    echo '` + hexed + `'
    exit 0
  fi
done
echo 'attributes:'
echo '    "mdat"<timedate>=0x32303236313231313038313530305A00  "20261211081500Z\000"'
`
	testenv.Program(t, filepath.Join(bin, "security"), script)
	t.Setenv("PATH", bin+string(os.PathListSeparator)+os.Getenv("PATH"))

	k := agyMacKeychain{user: agyKeyUser}
	ctx := context.Background()

	stamp, err := k.Stat(ctx)
	if err != nil || !strings.Contains(stamp, "20261211081500Z") {
		t.Fatalf("Stat = %q, %v", stamp, err)
	}
	got, err := k.Read(ctx)
	if err != nil || got != rawJSON {
		t.Fatalf("Read hex-encoded go-keyring-base64 = %q, %v; want %q", got, err, rawJSON)
	}

	t.Setenv("FAKE_AGY_SEC", "missing")
	if _, err := k.Stat(ctx); !errors.Is(err, errAgyNoEntry) {
		t.Fatalf("Stat missing = %v, want errAgyNoEntry", err)
	}
	if _, err := k.Read(ctx); !errors.Is(err, errAgyNoEntry) {
		t.Fatalf("Read missing = %v, want errAgyNoEntry", err)
	}

	t.Setenv("FAKE_AGY_SEC", "refused")
	if _, err := k.Read(ctx); !errors.Is(err, errKeychainRefused) {
		t.Fatalf("Read refused = %v, want errKeychainRefused", err)
	}

	t.Setenv("FAKE_AGY_SEC", "hang")
	cctx, cancel := context.WithCancel(context.Background())
	go func() {
		time.Sleep(100 * time.Millisecond)
		cancel()
	}()
	start := time.Now()
	_, err = k.Read(cctx)
	if !errors.Is(err, context.Canceled) {
		t.Fatalf("Read cancel err = %v, want context.Canceled", err)
	}
	if elapsed := time.Since(start); elapsed > 3*time.Second {
		t.Fatalf("Read cancel took %v", elapsed)
	}
}

func TestAgyMacKeychainWriteModesAndRedaction(t *testing.T) {
	bin := t.TempDir()
	logPath := filepath.Join(t.TempDir(), "sec.log")

	script := `#!/bin/sh
if [ "$1" = "-i" ]; then
  line=$(cat)
  printf 'MODE=interactive\n%s\n' "$line" > "` + logPath + `"
  case "$FAKE_AGY_WRITE" in
  benign-warn)
    echo 'objc[123]: Class Foo is implemented in both /a and /b' >&2
    exit 0
    ;;
  locked-exit0)
    echo 'security: SecKeychainAddGenericPassword /Users/u/Library/Keychains/login.keychain-db: User interaction is not allowed.' >&2
    exit 0
    ;;
  canceled-exit0)
    echo 'security: SecKeychainAddGenericPassword: User canceled the operation.' >&2
    exit 0
    ;;
  secret-leak)
    echo "security: SecKeychainAddGenericPassword failed for $line" >&2
    exit 0
    ;;
  esac
  exit 0
fi
printf 'MODE=direct\n%s\n' "$*" > "` + logPath + `"
exit 0
`
	testenv.Program(t, filepath.Join(bin, "security"), script)
	t.Setenv("PATH", bin+string(os.PathListSeparator)+os.Getenv("PATH"))

	k := agyMacKeychain{user: agyKeyUser}
	ctx := context.Background()
	secretPayload := `{"token":{"refresh_token":"SUPER-SECRET-RT-999"},"auth_method":"consumer","id_token_email":"a@x.com"}`

	t.Setenv("FAKE_AGY_WRITE", "benign-warn")
	if err := k.Write(ctx, secretPayload); err != nil {
		t.Fatalf("benign stderr warning failed Write: %v", err)
	}
	logged, err := os.ReadFile(logPath)
	if err != nil || !strings.Contains(string(logged), "MODE=interactive") || !strings.Contains(string(logged), "go-keyring-base64:") {
		t.Fatalf("unexpected interactive write log: %q (%v)", string(logged), err)
	}

	t.Setenv("FAKE_AGY_WRITE", "locked-exit0")
	err = k.Write(ctx, secretPayload)
	if err == nil || !strings.Contains(err.Error(), "locked or disallows interaction") {
		t.Fatalf("locked-exit0 err = %v", err)
	}

	t.Setenv("FAKE_AGY_WRITE", "canceled-exit0")
	err = k.Write(ctx, secretPayload)
	if !errors.Is(err, errKeychainRefused) {
		t.Fatalf("canceled-exit0 err = %v, want errKeychainRefused", err)
	}

	t.Setenv("FAKE_AGY_WRITE", "secret-leak")
	err = k.Write(ctx, secretPayload)
	if err == nil {
		t.Fatal("secret-leak: want error, got nil")
	}
	if strings.Contains(err.Error(), "SUPER-SECRET") || strings.Contains(err.Error(), "go-keyring-base64:") {
		t.Fatalf("Write error leaked secret: %v", err)
	}

	// Oversized rollback payload exceeding security -i's 4095-byte line limit
	// must fall back to direct argv mode when osascript is unavailable rather
	// than truncating silently.
	testenv.Program(t, filepath.Join(bin, "osascript"), "#!/bin/sh\nexit 1\n")
	t.Setenv("FAKE_AGY_WRITE", "")
	huge := `{"token":{"refresh_token":"r1"},"id_token":"` + strings.Repeat("a", 3400) + `"}`
	if err := k.Write(ctx, huge); err != nil {
		t.Fatalf("oversized Write failed: %v", err)
	}
	logged, err = os.ReadFile(logPath)
	if err != nil || !strings.Contains(string(logged), "MODE=direct") {
		t.Fatalf("oversized payload did not use direct mode fallback: %q (%v)", string(logged), err)
	}
}

// Both of agy's entries are told apart by user, in what is read, stamped and
// written; a fake `security`, never the real one.
func TestAgyMacKeychainNamesItsEntry(t *testing.T) {
	bin, log := t.TempDir(), filepath.Join(t.TempDir(), "args")
	testenv.Program(t, filepath.Join(bin, "security"), `#!/bin/sh
[ "$1" = "-i" ] && read -r line
echo "$* $line" | cut -d' ' -f1-7 >> "`+log+`"
echo '    "mdat"<timedate>=0x00  "20261211081500Z\000"'
`)
	t.Setenv("PATH", bin+string(os.PathListSeparator)+os.Getenv("PATH"))
	k, ctx := agyMacKeychain{user: agyKeyUnified}, context.Background()
	_, serr := k.Stat(ctx)
	_, rerr := k.Read(ctx)
	if err := errors.Join(serr, rerr, k.Write(ctx, "{}")); err != nil {
		t.Fatal(err)
	}
	b, _ := os.ReadFile(log)
	if n := strings.Count(string(b), "-s gemini -a antigravity-unified"); n != 3 {
		t.Fatalf("asked security for:\n%s", b)
	}
}
