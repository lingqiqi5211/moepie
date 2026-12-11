package provider

import (
	"bytes"
	"context"
	"encoding/base64"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"time"

	"github.com/yetone/magpie/internal/proc"
)

// agy keeps its own Google sign-in where go-keyring puts it: one entry,
// service "gemini" and user "antigravity", in the system's keyring. The
// Antigravity app (2.x) reads the same entry, so whichever account is in
// it is the account both are signed in to. The value is JSON
// ({"token":{access_token,refresh_token,expiry,…},"auth_method":"consumer",
// "id_token_email":…}); on macOS go-keyring writes it behind
// "go-keyring-base64:" (an older one hex-encoded it behind
// "go-keyring-encoded:"), on Windows as the credential's bytes, on Linux
// to the Secret Service as it is. Where agy has no keyring to use (WSL, a
// Linux with no D-Bus session) it keeps the same JSON in a file instead,
// .gemini/antigravity-cli/antigravity-oauth-token under its home.
//
// magpie writes it only to switch agy to another of its accounts
// (agy_switch.go), and only in place: macOS' item is updated
// (add-generic-password -U, which keeps its access list, so agy still
// reads it without asking), never deleted and added again; Windows'
// credential is written over by CredWriteW. On Linux it uses go-keyring
// (the same Secret Service client agy uses), and the fallback file is
// replaced by a rename.
const (
	agyKeyService = "gemini"
	agyKeyUser    = "antigravity"
)

// agyKeyring is agy's own sign-in where this computer keeps it. Read
// answers the JSON, errAgyNoEntry when there is none; any other error
// means it couldn't be read, which says nothing of what is there.
type agyKeyring interface {
	Read(ctx context.Context) (string, error)
	Write(ctx context.Context, value string) error
	// Where names it for a message: "macOS' keychain", a file's path, …
	Where() string
}

// agyKeyringStatter optionally returns a non-interactive change stamp
// (macOS Keychain's mdat without -w, or a token file's mtime+size) so the
// anti-overwrite guard can detect changes without reading the secret or
// triggering keychain authorization prompts.
type agyKeyringStatter interface {
	Stat(ctx context.Context) (string, error)
}

var errAgyNoEntry = errors.New("agy has no sign-in stored")

// agyEnvSignIns are what agy signs in with in place of its stored
// sign-in: a Gemini or Google API key, Application Default Credentials,
// Vertex AI. Set, the keyring isn't what agy runs on.
var agyEnvSignIns = []string{"GEMINI_API_KEY", "GOOGLE_API_KEY", "AGY_ADC_AUTH", "GOOGLE_GENAI_USE_VERTEXAI"}

// agyKeyringHere is agy's sign-in store on this computer; a var so tests
// put a stand-in in its place and never reach the real one.
var agyKeyringHere = agySystemKeyring

func agySystemKeyring() (agyKeyring, error) {
	for _, k := range agyEnvSignIns {
		if os.Getenv(k) != "" {
			return nil, fmt.Errorf("agy signs in with %s here, not with an account in the keyring", k)
		}
	}
	switch runtime.GOOS {
	case "darwin":
		if home, err := os.UserHomeDir(); err == nil && agyMacUsesFile(home) {
			return agyFileStore{path: agyTokenFile(home)}, nil
		}
		return agyMacKeychain{}, nil
	case "windows":
		return agyWinCredential{}, nil
	case "linux":
		home, err := os.UserHomeDir()
		if err != nil {
			return nil, err
		}
		if agyLinuxUsesFile() {
			return agyFileStore{path: agyTokenFile(home)}, nil
		}
		return newAgySecretService(home)
	}
	return nil, fmt.Errorf("magpie doesn't switch agy's account on %s", runtime.GOOS)
}

// agyMacUsesFile reports whether an SSH session on macOS is using agy's
// file-backed sign-in under home (matching agyRunningNow's SSH_CONNECTION
// rule). Only falls back when the file already exists so local or unlocked
// keychain sessions continue using the login keychain.
var agyMacUsesFile = func(home string) bool {
	if os.Getenv("SSH_CONNECTION") == "" {
		return false
	}
	_, err := os.Stat(agyTokenFile(home))
	return err == nil
}

// agyLinuxUsesFile says agy keeps its sign-in in its file rather than the
// Secret Service on this Linux: under WSL, or with no D-Bus session.
var agyLinuxUsesFile = func() bool {
	if os.Getenv("WSL_DISTRO_NAME") != "" || os.Getenv("WSL_INTEROP") != "" {
		return true
	}
	if _, err := os.Stat("/proc/sys/fs/binfmt_misc/WSLInterop"); err == nil {
		return true
	}
	return os.Getenv("DBUS_SESSION_BUS_ADDRESS") == ""
}

// agyTokenFile is where an agy whose home is home keeps its sign-in when
// it uses no keyring.
func agyTokenFile(home string) string {
	return filepath.Join(home, ".gemini", "antigravity-cli", "antigravity-oauth-token")
}

// agyDecode is a stored value's JSON as go-keyring wrote it. It also unwraps
// hex output produced by macOS `security find-generic-password -w` when a
// stored value contains a trailing newline or non-printable byte (since
// keychainText only unwraps hex that decodes directly to JSON, missing
// hex-encoded "go-keyring-base64:..." payloads).
func agyDecode(raw string) string {
	v := strings.TrimSpace(raw)
	if !strings.HasPrefix(v, "{") &&
		!strings.HasPrefix(v, "go-keyring-base64:") &&
		!strings.HasPrefix(v, "go-keyring-encoded:") &&
		len(v) >= 2 && len(v)%2 == 0 {
		if b, err := hex.DecodeString(v); err == nil {
			dec := strings.TrimSpace(string(b))
			if strings.HasPrefix(dec, "go-keyring-base64:") ||
				strings.HasPrefix(dec, "go-keyring-encoded:") ||
				json.Valid([]byte(dec)) {
				v = dec
			}
		}
	}
	switch {
	case strings.HasPrefix(v, "go-keyring-base64:"):
		if b, err := base64.StdEncoding.DecodeString(strings.TrimPrefix(v, "go-keyring-base64:")); err == nil {
			return string(b)
		}
	case strings.HasPrefix(v, "go-keyring-encoded:"):
		if b, err := hex.DecodeString(strings.TrimPrefix(v, "go-keyring-encoded:")); err == nil {
			return string(b)
		}
	}
	return v
}

// agyKeyWait bounds a background/default keyring operation.
var agyKeyWait = 15 * time.Second

// agyMacInteractiveLineMax is the maximum command line length macOS
// `security -i` accepts safely per line (its internal fgets buffer is 4096
// bytes including the trailing NUL, so lines >= 4096 bytes truncate or fail).
const agyMacInteractiveLineMax = 4095

// agyMacKeychain is the login keychain's generic password, through
// `security` as go-keyring runs it: the item's access list names
// `security`, so agy, which reads it through `security` too, still reads
// it without a prompt after magpie wrote it.
type agyMacKeychain struct{}

func (agyMacKeychain) Where() string { return "macOS' keychain" }

func (agyMacKeychain) Stat(ctx context.Context) (string, error) {
	stamp, err := (securityKeychain{}).statContext(ctx, agyKeyService, agyKeyUser)
	if errors.Is(err, fs.ErrNotExist) {
		return "", errAgyNoEntry
	}
	return stamp, err
}

func (agyMacKeychain) Read(ctx context.Context) (string, error) {
	b, err := (securityKeychain{}).findContext(ctx, agyKeyService, agyKeyUser)
	if errors.Is(err, fs.ErrNotExist) {
		return "", errAgyNoEntry
	}
	if err != nil {
		return "", err
	}
	return agyDecode(string(b)), nil
}

// Write updates the item in place (-U), its secret given on `security
// -i`'s standard input, as go-keyring does, so it is never on a command
// line another process can read. The value goes base64-encoded behind
// go-keyring's prefix, which agy decodes. When a rollback payload would
// exceed `security -i`'s 4095-byte line limit, it falls back to direct
// argv invocation so the original sign-in is not truncated.
func (agyMacKeychain) Write(ctx context.Context, value string) error {
	enc := "go-keyring-base64:" + base64.StdEncoding.EncodeToString([]byte(value))
	if _, ok := ctx.Deadline(); !ok {
		var cancel context.CancelFunc
		ctx, cancel = context.WithTimeout(ctx, agyKeyWait)
		defer cancel()
	}
	// service, user and the base64 text hold only [A-Za-z0-9+/=:-], so
	// bare tokens match go-keyring's shellescape.Quote output cleanly.
	line := fmt.Sprintf("add-generic-password -U -s %s -a %s -w %s\n", agyKeyService, agyKeyUser, enc)
	var cmd *exec.Cmd
	if len(line) <= agyMacInteractiveLineMax {
		cmd = proc.CommandContext(ctx, "security", "-i")
		cmd.Stdin = strings.NewReader(line)
	} else {
		cmd = proc.CommandContext(ctx, "security", "add-generic-password", "-U", "-s", agyKeyService, "-a", agyKeyUser, "-w", enc)
	}
	var errOut bytes.Buffer
	cmd.Stderr = &errOut
	err := cmd.Run()
	if err == nil && !agyMacHasSecurityError(errOut.String()) {
		return nil
	}
	return agyMacWriteError(ctx, err, errOut.String())
}

// agyMacHasSecurityError reports whether `security` stderr contains an actual
// keychain error line (`security -i` prints errors to stderr yet exits 0).
// Unrelated runtime warnings do not match and are ignored so writes succeed.
func agyMacHasSecurityError(stderr string) bool {
	for line := range strings.Lines(stderr) {
		l := strings.TrimSpace(line)
		if l == "" {
			continue
		}
		if strings.HasPrefix(l, "security:") ||
			strings.Contains(l, "SecKeychain") ||
			strings.Contains(l, "SecItem") ||
			strings.Contains(l, "OSStatus") ||
			strings.Contains(l, "errSec") {
			return true
		}
	}
	return false
}

// agyMacWriteError maps a `security` write failure to a safe, token-free
// error reason so failures can be diagnosed without ever echoing credentials.
func agyMacWriteError(ctx context.Context, err error, stderr string) error {
	if errors.Is(ctx.Err(), context.Canceled) {
		return context.Canceled
	}
	if ctx.Err() != nil {
		return errKeychainNoAnswer
	}
	var exit *exec.ExitError
	if errors.As(err, &exit) && (exit.ExitCode() == 51 || exit.ExitCode() == 128) {
		return errKeychainRefused
	}
	low := strings.ToLower(stderr)
	switch {
	case strings.Contains(low, "user canceled") || strings.Contains(low, "auth failed") || strings.Contains(low, "-128") || strings.Contains(low, "-25293"):
		return errKeychainRefused
	case strings.Contains(low, "user interaction is not allowed") || strings.Contains(low, "-25308"):
		return errors.New("macOS's keychain is locked or disallows interaction")
	case strings.Contains(low, "keychain could not be found") || strings.Contains(low, "keychain cannot be found") || strings.Contains(low, "-25294"):
		return errors.New("macOS's login keychain could not be found")
	case strings.Contains(low, "data is too large") || strings.Contains(low, "errsecdatatoolarge") || strings.Contains(low, "-25302"):
		return errors.New("agy's sign-in is too large for macOS's keychain")
	}
	if exit != nil {
		return fmt.Errorf("the keychain didn't take agy's sign-in (security exit %d)", exit.ExitCode())
	}
	return errors.New("the keychain didn't take agy's sign-in")
}

// agyFileStore is agy's file sign-in, replaced whole by a rename.
type agyFileStore struct{ path string }

func (f agyFileStore) Where() string { return f.path }

func (f agyFileStore) Stat(context.Context) (string, error) {
	fi, err := os.Stat(f.path)
	if errors.Is(err, fs.ErrNotExist) {
		return "", errAgyNoEntry
	}
	if err != nil {
		return "", err
	}
	return fmt.Sprintf("%d:%d", fi.ModTime().UnixNano(), fi.Size()), nil
}

func (f agyFileStore) Read(context.Context) (string, error) {
	b, err := os.ReadFile(f.path)
	if errors.Is(err, fs.ErrNotExist) {
		return "", errAgyNoEntry
	}
	if err != nil {
		return "", err
	}
	return agyDecode(string(b)), nil
}

func (f agyFileStore) Write(_ context.Context, value string) error {
	return writePrivate(f.path, []byte(value))
}

// agyWinCredential is Credential Manager's generic credential
// "gemini:antigravity", its blob the value's bytes as they are.
type agyWinCredential struct{}

func (agyWinCredential) Where() string { return "Windows' Credential Manager" }

func (agyWinCredential) Read(context.Context) (string, error) {
	b, err := agyCredRead(agyKeyService + ":" + agyKeyUser)
	if err != nil {
		return "", err
	}
	return agyDecode(string(b)), nil
}

func (agyWinCredential) Write(_ context.Context, value string) error {
	return agyCredWrite(agyKeyService+":"+agyKeyUser, agyKeyUser, []byte(value))
}
