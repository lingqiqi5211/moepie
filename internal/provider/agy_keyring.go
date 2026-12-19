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

// agy keeps its own Google sign-in where go-keyring puts it: an entry of
// service "gemini" in the system's keyring. Up to agy 1.5.29 that is user
// "antigravity", which the Antigravity app (2.x) reads too, so whichever
// account is in it is the account both are signed in to. agy 1.5.30 and
// later sign in on a "unified" track: user "antigravity-unified", read
// while the empty flag file .gemini/antigravity-unified-session is in
// agy's home, the old entry while it isn't (agySlots, as agy's own
// slottedTokenStorage chooses). The value is JSON
// ({"token":{access_token,refresh_token,expiry,…},"auth_method":"consumer",
// "id_token_email":…, and "unified":true on the new track}); on macOS go-keyring writes it behind
// "go-keyring-base64:" (an older one hex-encoded it behind
// "go-keyring-encoded:"), on Windows as the credential's bytes, on Linux
// to the Secret Service as it is. Where agy has no keyring to use (WSL, a
// Linux with no D-Bus session) it keeps the same JSON in a file instead,
// .gemini/antigravity-cli/antigravity-oauth-token under its home, the
// unified track's in that name + "-unified" with the flag that name +
// "-unified-session" (agyFileSlots).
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
	// agyKeyUnified is agy 1.5.30's entry for the unified track.
	agyKeyUnified = "antigravity-unified"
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
	home, err := os.UserHomeDir()
	if err != nil {
		return nil, err
	}
	if agyUsesFile(runtime.GOOS, home) {
		return agyFileSlots(home), nil
	}
	legacy, err := agyEntryHere(agyKeyUser)
	if err != nil {
		return nil, err
	}
	unified, err := agyEntryHere(agyKeyUnified)
	if err != nil {
		return nil, err
	}
	return agySlots{legacy: legacy, unified: unified, flag: agyUnifiedFlag(home)}, nil
}

// agyUsesFile says agy whose home is home keeps its sign-in in files on
// the system goos, not in a keyring.
func agyUsesFile(goos, home string) bool {
	switch goos {
	case "darwin":
		return agyMacUsesFile(home)
	case "linux":
		return agyLinuxUsesFile() || !agySecretServiceAvailable()
	}
	return false
}

// agyEntryHere is the system keyring's entry of service "gemini" and user
// user; a var so tests put stand-ins in its place and never reach the
// real one.
var agyEntryHere = func(user string) (agyKeyring, error) { return agySystemEntry(runtime.GOOS, user) }

func agySystemEntry(goos, user string) (agyKeyring, error) {
	switch goos {
	case "darwin":
		return agyMacKeychain{user: user}, nil
	case "windows":
		return agyWinCredential{user: user}, nil
	case "linux":
		return newAgySecretService(user)
	}
	return nil, fmt.Errorf("magpie doesn't switch agy's account on %s", goos)
}

// agyUnifiedFlag is the file whose being there has an agy whose home is
// home read its keyring's unified entry.
func agyUnifiedFlag(home string) string {
	return filepath.Join(home, ".gemini", agyKeyUnified+"-session")
}

// agySlots is agy's sign-in as agy 1.5.30 and later keep it: the entry
// from before (legacy) and the unified one, with flag the file that says
// which agy reads. Saving a unified sign-in agy writes the unified entry,
// then the flag; saving one that isn't, the legacy entry, then takes the
// flag away (and the unified entry with it, which magpie leaves).
type agySlots struct {
	legacy, unified agyKeyring
	flag            string
}

func (s agySlots) Where() string { return s.legacy.Where() }

// onUnified is whether agy reads the unified entry. A flag that can't be
// looked at says nothing of which: agy itself refuses to go on then.
func (s agySlots) onUnified() (bool, error) {
	_, err := os.Stat(s.flag)
	switch {
	case err == nil:
		return true, nil
	case errors.Is(err, fs.ErrNotExist):
		return false, nil
	}
	return false, fmt.Errorf("magpie can't tell which of agy's sign-ins agy reads (%w)", err)
}

// Read is the entry agy reads, or the other when that one holds none: a
// unified entry with its flag gone, or a legacy one beside a flag agy
// left, is still the sign-in there is. An entry that can't be read is
// that error, never "none" with the other read in its place.
func (s agySlots) Read(ctx context.Context) (string, error) {
	uni, err := s.onUnified()
	if err != nil {
		return "", err
	}
	first, second := s.legacy, s.unified
	if uni {
		first, second = s.unified, s.legacy
	}
	v, err := first.Read(ctx)
	if !errors.Is(err, errAgyNoEntry) {
		return v, err
	}
	return second.Read(ctx)
}

// slotFor is the entry value goes into, on its own track.
func (s agySlots) slotFor(value string) agyKeyring {
	if agyUnified(value) {
		return s.unified
	}
	return s.legacy
}

// Write puts value where agy reads it, on its own track as agy saves it:
// a unified sign-in into the unified entry, then the flag made; one from
// before into the legacy entry, then the flag taken away. The other entry
// is left as it is, so a switch never deletes a sign-in.
func (s agySlots) Write(ctx context.Context, value string) error {
	if err := s.slotFor(value).Write(ctx, value); err != nil {
		return err
	}
	return s.setFlag(agyUnified(value))
}

// setFlag makes the flag, empty and the user's alone as agy does, or
// takes it away.
func (s agySlots) setFlag(on bool) error {
	if !on {
		if err := os.Remove(s.flag); err != nil && !errors.Is(err, fs.ErrNotExist) {
			return fmt.Errorf("agy would still read its unified sign-in: %w", err)
		}
		return nil
	}
	if err := os.MkdirAll(filepath.Dir(s.flag), 0o700); err != nil {
		return err
	}
	f, err := os.OpenFile(s.flag, os.O_WRONLY|os.O_CREATE|os.O_EXCL, 0o600)
	if errors.Is(err, fs.ErrExist) {
		return nil
	}
	if err != nil {
		return err
	}
	return f.Close()
}

// Stat stamps both entries and the flag, so the guard sees an older
// process writing to either. errAgyNoEntry when neither holds one; an
// entry that can't be stamped is an error, and the guard reads.
func (s agySlots) Stat(ctx context.Context) (string, error) {
	uni, err := s.onUnified()
	if err != nil {
		return "", err
	}
	stamps, none := [2]string{}, 0
	for i, k := range []agyKeyring{s.legacy, s.unified} {
		st, ok := k.(agyKeyringStatter)
		if !ok {
			return "", errAgyNoStamp
		}
		stamps[i], err = st.Stat(ctx)
		if errors.Is(err, errAgyNoEntry) {
			none++
		} else if err != nil {
			return "", err
		}
	}
	if none == 2 {
		return "", errAgyNoEntry
	}
	return fmt.Sprintf("%v|%s|%s", uni, stamps[0], stamps[1]), nil
}

// errAgyNoStamp is a keyring that gives no change stamp (Windows', the
// Secret Service): it is read instead.
var errAgyNoStamp = errors.New("this keyring has no change stamp")

// agyHeld is what agy's sign-in store held before magpie writes to it:
// live, the sign-in agy reads; legacy and unified, what each entry the
// write goes to held ("" for none, or an entry it leaves); uni, whether
// the flag was there. Backed up, and put back if the switch fails.
type agyHeld struct {
	live, legacy, unified string
	uni                   bool
}

// agyHold looks at what writing t to kr would write over. An entry that
// can't be read can't be kept, so the write isn't made; one t leaves
// isn't read.
func agyHold(ctx context.Context, kr agyKeyring, live string, t agyTarget) (agyHeld, error) {
	h := agyHeld{live: live}
	s, ok := kr.(agySlots)
	if !ok {
		return h, nil
	}
	var err error
	if h.uni, err = s.onUnified(); err != nil {
		return h, err
	}
	read := func(k agyKeyring) (string, error) {
		v, err := k.Read(ctx)
		if errors.Is(err, errAgyNoEntry) {
			return "", nil
		}
		return v, err
	}
	if t.legacy != "" {
		if h.legacy, err = read(s.legacy); err != nil {
			return h, err
		}
	}
	if t.unified != "" {
		if h.unified, err = read(s.unified); err != nil {
			return h, err
		}
	}
	return h, nil
}

// other is a sign-in the write replaces besides the one agy reads: with
// agy on its unified sign-in, what its older entry held.
func (h agyHeld) other() string {
	for _, v := range []string{h.legacy, h.unified} {
		if v != "" && v != h.live {
			return v
		}
	}
	return ""
}

// putBack undoes a write of t to kr: each entry written has what it had,
// and agy reads the entry it read. An entry that was empty can't be
// emptied again: the flag then points agy at the other, which live is in.
func (h agyHeld) putBack(ctx context.Context, kr agyKeyring, t agyTarget) error {
	s, ok := kr.(agySlots)
	if !ok {
		if h.live == "" {
			return nil
		}
		return kr.Write(ctx, h.live)
	}
	var errs []error
	if t.legacy != "" && h.legacy != "" {
		errs = append(errs, s.legacy.Write(ctx, h.legacy))
	}
	if t.unified != "" && h.unified != "" {
		errs = append(errs, s.unified.Write(ctx, h.unified))
	}
	uni := h.uni
	stuckLegacy := t.legacy != "" && h.legacy == ""
	stuckUnified := t.unified != "" && h.unified == ""
	if h.live != "" && (uni && stuckUnified || !uni && stuckLegacy) {
		uni = !uni
	}
	errs = append(errs, s.setFlag(uni))
	return errors.Join(errs...)
}

// agyUnified is whether a stored sign-in is of agy's unified track
// ("unified": true), which agy keeps in the unified entry.
func agyUnified(value string) bool {
	var v struct {
		Unified bool `json:"unified"`
	}
	return json.Unmarshal([]byte(value), &v) == nil && v.Unified
}

// agyFileSlots is the sign-in agy whose home is home keeps in files, where
// it uses no keyring: agyTokenFile and its unified track's beside it.
func agyFileSlots(home string) agySlots {
	f := agyTokenFile(home)
	return agySlots{legacy: agyFileStore{path: f}, unified: agyFileStore{path: f + "-unified"}, flag: f + "-unified-session"}
}

// agySignedInAt says an agy whose home is home keeps a sign-in in a file,
// on either track.
func agySignedInAt(home string) bool {
	f := agyTokenFile(home)
	for _, p := range []string{f, f + "-unified"} {
		if _, err := os.Stat(p); err == nil {
			return true
		}
	}
	return false
}

// agyMacUsesFile reports whether an SSH session on macOS is using agy's
// file-backed sign-in under home (matching agyRunningNow's SSH_CONNECTION
// rule). Only falls back when the file already exists so local or unlocked
// keychain sessions continue using the login keychain.
var agyMacUsesFile = func(home string) bool {
	if os.Getenv("SSH_CONNECTION") == "" {
		return false
	}
	return agySignedInAt(home)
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
// it uses no keyring, on the track from before 1.5.30 (agyFileSlots has
// both).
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
type agyMacKeychain struct{ user string }

func (agyMacKeychain) Where() string { return "macOS' keychain" }

func (k agyMacKeychain) Stat(ctx context.Context) (string, error) {
	stamp, err := (securityKeychain{}).statContext(ctx, agyKeyService, k.user)
	if errors.Is(err, fs.ErrNotExist) {
		return "", errAgyNoEntry
	}
	return stamp, err
}

func (k agyMacKeychain) Read(ctx context.Context) (string, error) {
	b, err := (securityKeychain{}).findContext(ctx, agyKeyService, k.user)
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
func (k agyMacKeychain) Write(ctx context.Context, value string) error {
	enc := "go-keyring-base64:" + base64.StdEncoding.EncodeToString([]byte(value))
	if _, ok := ctx.Deadline(); !ok {
		var cancel context.CancelFunc
		ctx, cancel = context.WithTimeout(ctx, agyKeyWait)
		defer cancel()
	}
	// service, user and the base64 text hold only [A-Za-z0-9+/=:-], so
	// bare tokens match go-keyring's shellescape.Quote output cleanly.
	line := fmt.Sprintf("add-generic-password -U -s %s -a %s -w %s\n", agyKeyService, k.user, enc)
	var cmd *exec.Cmd
	if len(line) <= agyMacInteractiveLineMax {
		cmd = proc.CommandContext(ctx, "security", "-i")
		cmd.Stdin = strings.NewReader(line)
	} else {
		cmd = proc.CommandContext(ctx, "security", "add-generic-password", "-U", "-s", agyKeyService, "-a", k.user, "-w", enc)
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
// "gemini:<user>" (go-keyring's service:username), its blob the value's
// bytes as they are.
type agyWinCredential struct{ user string }

func (agyWinCredential) Where() string { return "Windows' Credential Manager" }

func (c agyWinCredential) Read(context.Context) (string, error) {
	b, err := agyCredReadHere(agyKeyService + ":" + c.user)
	if err != nil {
		return "", err
	}
	return agyDecode(string(b)), nil
}

func (c agyWinCredential) Write(_ context.Context, value string) error {
	return agyCredWriteHere(agyKeyService+":"+c.user, c.user, []byte(value))
}

// agyCredReadHere and agyCredWriteHere are Credential Manager; a test
// stands in for them, on any system.
var (
	agyCredReadHere  = agyCredRead
	agyCredWriteHere = agyCredWrite
)
