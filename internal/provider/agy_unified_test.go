package provider

import (
	"context"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
	"time"

	"github.com/yetone/magpie/internal/proc"
)

// agy 1.5.30 and later keep their sign-in in the keyring entry
// "gemini"/"antigravity-unified", read while the flag file
// ~/.gemini/antigravity-unified-session is there (upstream #10326).

// agyReporterUnified is the reporter's gemini:antigravity-unified entry, as
// they posted it on #10326, redacted.
const agyReporterUnified = `{
  "auth_method": "consumer",
  "id_token_email": "<user@example.com>",
  "token": {
    "access_token": "<redacted>",
    "expiry": "<RFC3339>",
    "refresh_token": "<redacted>",
    "token_type": "Bearer"
  },
  "unified": true
}`

// agyUnifiedValue is the reporter's entry with its redactions filled in.
func agyUnifiedValue(email, refresh, access string, expiry time.Time) string {
	return strings.NewReplacer(
		"<user@example.com>", email,
		`"access_token": "<redacted>"`, `"access_token": "`+access+`"`,
		`"refresh_token": "<redacted>"`, `"refresh_token": "`+refresh+`"`,
		"<RFC3339>", expiry.Format(time.RFC3339),
	).Replace(agyReporterUnified)
}

func agyFlagged(flag string) bool {
	_, err := os.Stat(flag)
	return err == nil
}

// agySlotsHere is agySlots over two stand-in entries and a flag in a
// temporary folder, the flag made when on.
func agySlotsHere(t *testing.T, legacy, unified string, on bool) (agySlots, *agyFakeKeyring, *agyFakeKeyring) {
	t.Helper()
	l, u := &agyFakeKeyring{value: legacy}, &agyFakeKeyring{value: unified}
	s := agySlots{legacy: l, unified: u, flag: agyUnifiedFlag(t.TempDir())}
	if on {
		if err := s.setFlag(true); err != nil {
			t.Fatal(err)
		}
	}
	return s, l, u
}

// The entry agy reads is the one read: the unified one while its flag is
// there, the one from before while it isn't, the other when that one holds
// nothing.
func TestAgySlotsReadTheEntryAgyReads(t *testing.T) {
	ctx := context.Background()
	uv := agyUnifiedValue("u@x.com", "ru", "acc-u", time.Now().Add(time.Hour))
	lv := agyValue("l@x.com", "rl", "acc-l", time.Now().Add(time.Hour))
	for _, c := range []struct {
		name            string
		legacy, unified string
		flag            bool
		want            string
	}{
		{"the flag", lv, uv, true, uv},
		{"the flag, the old entry gone (the reporter's)", "", uv, true, uv},
		{"the flag left by agy, no unified entry", lv, "", true, lv},
		{"no flag", lv, uv, false, lv},
		{"no flag, no old entry", "", uv, false, uv},
		{"neither", "", "", true, ""},
	} {
		s, _, _ := agySlotsHere(t, c.legacy, c.unified, c.flag)
		got, err := s.Read(ctx)
		if got != c.want || (c.want == "") != errors.Is(err, errAgyNoEntry) {
			t.Errorf("%s: Read = %q, %v", c.name, got, err)
		}
	}
}

// An entry or flag that can't be read says nothing of who agy is on: it is
// that error, never "signed out" or the other entry in its place.
func TestAgySlotsUnreadableIsUnknown(t *testing.T) {
	ctx := context.Background()
	lv := agyValue("l@x.com", "rl", "acc-l", time.Now().Add(time.Hour))
	uv := agyUnifiedValue("u@x.com", "ru", "acc-u", time.Now().Add(time.Hour))
	unknown := func(name string, s agySlots) {
		t.Helper()
		if got, err := s.Read(ctx); err == nil || errors.Is(err, errAgyNoEntry) || got != "" {
			t.Errorf("%s read as %q, %v", name, got, err)
		}
	}
	s, _, u := agySlotsHere(t, lv, "", true)
	u.readErr = errors.New("locked")
	unknown("an unreadable unified entry", s)

	s, l, _ := agySlotsHere(t, "", uv, false)
	l.readErr = errors.New("locked")
	unknown("an unreadable old entry", s)

	if runtime.GOOS != "windows" { // a folder that is a file reads as "not there" there
		s, _, _ = agySlotsHere(t, lv, uv, false)
		writeAgyFile(t, filepath.Dir(s.flag), "")
		unknown("a flag that can't be looked at", s)
	}
}

func writeAgyFile(t *testing.T, path, v string) {
	t.Helper()
	if err := os.MkdirAll(filepath.Dir(path), 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, []byte(v), 0o600); err != nil {
		t.Fatal(err)
	}
}

// A sign-in is written where agy reads it: a unified one into the unified
// entry with the flag made, one from before into the old entry with the
// flag taken away. Neither entry is deleted.
func TestAgySlotsWriteFollowsTheTrack(t *testing.T) {
	ctx := context.Background()
	uv := agyUnifiedValue("u@x.com", "ru", "acc-u", time.Now().Add(time.Hour))
	lv := agyValue("l@x.com", "rl", "acc-l", time.Now().Add(time.Hour))
	s, legacy, unified := agySlotsHere(t, lv, "", false)
	for range 2 { // the second with the flag there already
		if err := s.Write(ctx, uv); err != nil {
			t.Fatal(err)
		}
	}
	if unified.value != uv || legacy.value != lv || len(legacy.writes) != 0 {
		t.Fatalf("unified %q, legacy %q (%d writes)", unified.value, legacy.value, len(legacy.writes))
	}
	fi, err := os.Stat(s.flag)
	if err != nil || fi.Size() != 0 || (runtime.GOOS != "windows" && fi.Mode().Perm() != 0o600) {
		t.Fatalf("the flag: %v, %v", fi, err)
	}
	lv2 := agyValue("m@x.com", "rm", "acc-m", time.Now().Add(time.Hour))
	if err := s.Write(ctx, lv2); err != nil {
		t.Fatal(err)
	}
	if got, err := s.Read(ctx); err != nil || got != lv2 || unified.value != uv || agyFlagged(s.flag) {
		t.Fatalf("read back %q, %v; unified %q, flag %v", got, err, unified.value, agyFlagged(s.flag))
	}
}

// Each system's store names agy's two entries: Windows' Credential Manager
// by go-keyring's "service:username", macOS' keychain and Linux' Secret
// Service by user (agy_keyring_mac_unix_test.go and
// agy_keyring_secret_test.go ask the stand-in for each).
func TestAgySystemEntriesNameBothTracks(t *testing.T) {
	creds := map[string]string{}
	oldR, oldW := agyCredReadHere, agyCredWriteHere
	t.Cleanup(func() { agyCredReadHere, agyCredWriteHere = oldR, oldW })
	agyCredReadHere = func(target string) ([]byte, error) {
		if v, ok := creds[target]; ok {
			return []byte(v), nil
		}
		return nil, errAgyNoEntry
	}
	agyCredWriteHere = func(target, user string, b []byte) error {
		if target != "gemini:"+user {
			t.Errorf("target %q for user %q", target, user)
		}
		creds[target] = string(b)
		return nil
	}
	l, err := agySystemEntry("windows", agyKeyUser)
	if err != nil {
		t.Fatal(err)
	}
	u, err := agySystemEntry("windows", agyKeyUnified)
	if err != nil {
		t.Fatal(err)
	}
	s := agySlots{legacy: l, unified: u, flag: agyUnifiedFlag(t.TempDir())}
	ctx := context.Background()
	lv := agyValue("l@x.com", "rl", "acc-l", time.Now().Add(time.Hour))
	uv := agyUnifiedValue("u@x.com", "ru", "acc-u", time.Now().Add(time.Hour))
	if err := errors.Join(s.Write(ctx, lv), s.Write(ctx, uv)); err != nil {
		t.Fatal(err)
	}
	if len(creds) != 2 || creds["gemini:antigravity"] != lv || creds["gemini:antigravity-unified"] != uv {
		t.Fatalf("credentials: %q", creds)
	}
	if got, err := s.Read(ctx); err != nil || got != uv {
		t.Fatalf("Read = %q, %v", got, err)
	}
	for goos, want := range map[string]agyKeyring{"darwin": agyMacKeychain{user: agyKeyUnified}} {
		if k, err := agySystemEntry(goos, agyKeyUnified); err != nil || k != want {
			t.Errorf("%s: %#v, %v", goos, k, err)
		}
	}
	if _, err := agySystemEntry("plan9", agyKeyUnified); err == nil {
		t.Error("plan9 has an entry")
	}
}

// agy's sign-in store on this computer has both entries, and the flag in
// the user's home.
func TestAgySystemKeyringReadsTheUnifiedEntry(t *testing.T) {
	home := signIn(t)
	for _, k := range append([]string{"SSH_CONNECTION"}, agyEnvSignIns...) {
		t.Setenv(k, "")
	}
	oldFile, oldEntry, oldAvail := agyLinuxUsesFile, agyEntryHere, agySecretServiceAvailable
	t.Cleanup(func() { agyLinuxUsesFile, agyEntryHere, agySecretServiceAvailable = oldFile, oldEntry, oldAvail })
	agyLinuxUsesFile = func() bool { return false }
	agySecretServiceAvailable = func() bool { return true }
	uv := agyUnifiedValue("u@x.com", "ru", "acc-u", time.Now().Add(time.Hour))
	entries := map[string]*agyFakeKeyring{agyKeyUser: {}, agyKeyUnified: {value: uv}}
	agyEntryHere = func(user string) (agyKeyring, error) {
		k, ok := entries[user]
		if !ok {
			t.Fatalf("asked for entry %q", user)
		}
		return k, nil
	}
	flag := filepath.Join(home, ".gemini", "antigravity-unified-session")
	writeAgyFile(t, flag, "")
	kr, err := agySystemKeyring()
	if err != nil {
		t.Fatal(err)
	}
	if got, err := kr.Read(context.Background()); err != nil || got != uv {
		t.Fatalf("Read = %q, %v", got, err)
	}
	if err := kr.Write(context.Background(), agyValue("l@x.com", "rl", "x", time.Now())); err != nil {
		t.Fatal(err)
	}
	if entries[agyKeyUser].value == "" || entries[agyKeyUnified].value != uv || agyFlagged(flag) {
		t.Fatal("a sign-in from before 1.5.30 wasn't written to the old entry alone, its flag gone")
	}
}

// Where agy keeps its sign-in in files (WSL, no D-Bus, macOS over SSH), the
// unified one is <token file>-unified and its flag <token file>-unified-session.
func TestAgyFileSlotsUnified(t *testing.T) {
	home := signIn(t)
	t.Setenv("SSH_CONNECTION", "1.2.3.4 5 6.7.8.9 22")
	if agyUsesFile("darwin", home) {
		t.Fatal("macOS over SSH reads files that aren't there")
	}
	f := agyTokenFile(home)
	uv := agyUnifiedValue("u@x.com", "ru", "acc-u", time.Now().Add(time.Hour))
	writeAgyFile(t, f+"-unified", uv)
	writeAgyFile(t, f+"-unified-session", "")
	if !agyUsesFile("darwin", home) {
		t.Fatal("macOS over SSH doesn't see a unified sign-in in a file")
	}
	if agyUsesFile("windows", home) {
		t.Fatal("Windows keeps no sign-in in files")
	}
	ctx := context.Background()
	s := agyFileSlots(home)
	before, err := s.Stat(ctx)
	if err != nil {
		t.Fatal(err)
	}
	if got, err := s.Read(ctx); err != nil || got != uv {
		t.Fatalf("Read = %q, %v", got, err)
	}
	if err := s.Write(ctx, agyValue("l@x.com", "rl", "x", time.Now())); err != nil {
		t.Fatal(err)
	}
	if agyFlagged(f + "-unified-session") {
		t.Fatal("the flag is still there")
	}
	// the guard's stamp tells the flag alone coming back
	mid, _ := s.Stat(ctx)
	writeAgyFile(t, f+"-unified-session", "")
	if after, err := s.Stat(ctx); err != nil || before == mid || after == mid {
		t.Fatalf("stamps %q, %q, %q (%v)", before, mid, after, err)
	}
}

// A unified sign-in is renewed through agy's unified client, its id and
// secret, never Antigravity's: its new expiry in local time as agy writes
// it, with no expires_in, and the id_token's email held to the sign-in's.
func TestAgyRenewRenewsUnifiedSignInsThroughTheirClient(t *testing.T) {
	w := agyWorld(t)
	uv := agyUnifiedValue("u@x.com", "ru", "acc-u", time.Now().Add(-time.Hour))
	got, err := agyRenew(context.Background(), uv)
	if err != nil || w.uni.Load() != 1 || w.google.Load() != 1 {
		t.Fatalf("agyRenew = %q, %v; unified client asked %d of %d", got, err, w.uni.Load(), w.google.Load())
	}
	s, err := agyParse(got)
	if err != nil || !agyUnified(got) || s.Email != "u@x.com" || s.refreshToken() != "ru" || s.accessToken() != "fresh-ru" {
		t.Fatalf("renewed to %q", got)
	}
	var m struct {
		Token map[string]any `json:"token"`
	}
	_ = json.Unmarshal([]byte(got), &m)
	exp, _ := m.Token["expiry"].(string)
	at, err := time.Parse(time.RFC3339Nano, exp)
	if err != nil || time.Until(at) < 50*time.Minute || exp != at.Local().Format(time.RFC3339Nano) {
		t.Errorf("expiry %q (%v)", exp, err)
	}
	if _, ok := m.Token["expires_in"]; ok {
		t.Errorf("expires_in written: %v", m.Token)
	}
	// Google renewing it as another account's: refused
	if _, err := agyRenew(context.Background(), agyUnifiedValue("b@x.com", "ru", "acc", time.Now())); err == nil || !strings.Contains(err.Error(), "u@x.com's, not b@x.com's") {
		t.Errorf("another's = %v", err)
	}
	// Google refusing it: sign in again
	w.refuse.Store(true)
	if _, err := agyRenew(context.Background(), uv); err == nil || !strings.Contains(err.Error(), "Google no longer takes") {
		t.Errorf("refused = %v", err)
	}
	// Google out of reach: taken as it is, agy renewing it itself
	w.refuse.Store(false)
	w.googleUp.Store(false)
	if got, err := agyRenew(context.Background(), uv); err != nil || got != uv {
		t.Errorf("Google down = %q, %v", got, err)
	}
}

// agyUnifiedWorld is agyWorld with agy on its own unified sign-in to
// u@x.com, as 1.5.30 and later leave it, and old in the entry from before.
func agyUnifiedWorld(t *testing.T, old string) (w *agyWorldT, s agySlots, legacy, unified *agyFakeKeyring) {
	t.Helper()
	w = agyWorld(t)
	s, legacy, unified = agySlotsHere(t, old, agyUnifiedValue("u@x.com", "ru", "acc-u", time.Now().Add(time.Hour)), true)
	agyKeyringHere = func() (agyKeyring, error) { return s, nil }
	return w, s, legacy, unified
}

// agyDesktop says the Antigravity app is installed here, or isn't.
func agyDesktop(installed bool) { AgyDesktopInstalled = func() bool { return installed } }

// A switch away from a unified sign-in, the app not installed, is one agy
// sees, and loses none: the unified entry stays, and both it and the
// sign-in the old entry held are in the backups.
func TestAgySwitchFromAUnifiedSignInKeepsBoth(t *testing.T) {
	old := agyValue("old@x.com", "ro", "acc-o", time.Now().Add(time.Hour))
	_, s, legacy, unified := agyUnifiedWorld(t, old)
	agyDesktop(false)
	uv := unified.value
	if err := SwitchAgyLogin("b@x.com"); err != nil {
		t.Fatal(err)
	}
	live, err := s.Read(context.Background())
	if got, _ := agyParse(live); err != nil || got.Email != "b@x.com" || got.refreshToken() != "rb" {
		t.Fatalf("agy reads %q, %v", live, err)
	}
	if unified.value != uv || unified.writeCount() != 0 || agyFlagged(s.flag) {
		t.Fatalf("unified entry %q (%d writes), flag %v", unified.value, unified.writeCount(), agyFlagged(s.flag))
	}
	for path, want := range map[string]string{agyBackupPath(): uv, agyBackupOtherPath(): old} {
		if b, err := os.ReadFile(path); err != nil || string(b) != want {
			t.Errorf("%s = %q, %v", filepath.Base(path), b, err)
		}
	}
	// the next switch replaces only what agy reads: the other backup stays
	if err := SwitchAgyLogin("a@x.com"); err != nil && !strings.Contains(err.Error(), "Google no longer takes") {
		t.Fatal(err)
	}
	if b, _ := os.ReadFile(agyBackupOtherPath()); string(b) != old {
		t.Errorf("the other backup was written over: %q", b)
	}
	_ = legacy
}

// A switch that fails leaves agy on its unified sign-in, the flag with it,
// and the old entry with what it held.
func TestAgyFailedSwitchPutsBothTracksBack(t *testing.T) {
	for _, old := range []string{"", agyValue("old@x.com", "ro", "acc-o", time.Now().Add(time.Hour))} {
		_, s, legacy, unified := agyUnifiedWorld(t, old)
		uv := unified.value
		legacy.keeps = func(v string) string {
			if strings.Contains(v, "fresh-rb") {
				return agyValue("wrong@x.com", "r-wrong", "acc-w", time.Now().Add(time.Hour))
			}
			return v
		}
		if err := SwitchAgyLogin("b@x.com"); err == nil || !strings.Contains(err.Error(), "didn't keep") {
			t.Fatalf("err = %v", err)
		}
		if got, err := s.Read(context.Background()); err != nil || got != uv || !agyFlagged(s.flag) {
			t.Fatalf("agy reads %q, %v after a failed switch (flag %v)", got, err, agyFlagged(s.flag))
		}
		if old != "" && legacy.getRaw() != old {
			t.Fatalf("the old entry = %q", legacy.getRaw())
		}
	}
}

// An old entry that can't be read can't be backed up, so nothing is written
// over it, though agy's own, unified sign-in reads well.
func TestAgySwitchRefusedWhenTheOtherEntryIsUnreadable(t *testing.T) {
	_, s, legacy, unified := agyUnifiedWorld(t, "")
	legacy.readErr = errors.New("access denied")
	err := SwitchAgyLogin("b@x.com")
	if err == nil || !strings.Contains(err.Error(), "access denied") || !strings.Contains(err.Error(), "nothing was changed") {
		t.Fatalf("err = %v", err)
	}
	if legacy.writeCount() != 0 || unified.writeCount() != 0 || !agyFlagged(s.flag) {
		t.Fatal("something was changed")
	}
}

// agy on its own unified sign-in to the account picked is left there:
// nothing is written, and it is magpie's pick.
func TestAgySwitchToItsOwnUnifiedAccountWritesNothing(t *testing.T) {
	w, s, legacy, unified := agyUnifiedWorld(t, "")
	unified.value = agyUnifiedValue("B@x.com", "ru-b", "acc-ub", time.Now().Add(time.Hour))
	if err := SwitchAgyLogin("b@x.com"); err != nil {
		t.Fatal(err)
	}
	if legacy.writeCount()+unified.writeCount() != 0 || !agyFlagged(s.flag) || w.google.Load() != 0 {
		t.Fatal("a switch to the account agy is on wrote something")
	}
	if ls := Logins("antigravity"); !ls[0].Active || ls[0].User != "b@x.com" {
		t.Fatalf("first login = %+v", ls)
	}
	// and the sign-in is kept with b@x.com, for a switch back to it
	if got := agyUnifiedSaved("b@x.com"); got != unified.value {
		t.Fatalf("kept %q", got)
	}
}

// An older agy on the unified track renews its token into the unified entry
// and makes the flag again, over a switch. The guard sees it there and puts
// the switch back; a sign-in to another account on that track is the user's,
// and ends the guard.
func TestAgyGuardWatchesTheUnifiedEntry(t *testing.T) {
	_, s, _, unified := agyUnifiedWorld(t, "")
	agyDesktop(false)
	agyFamily = func(context.Context) ([]proc.Kin, error) {
		return []proc.Kin{{PID: 20, PPID: 1, Args: `C:\Users\me\AppData\Local\agy\bin\agy.exe`}}, nil
	}
	if err := SwitchAgyLogin("b@x.com"); err != nil {
		t.Fatal(err)
	}
	ctx := context.Background()
	on := func() string { v, _ := s.Read(ctx); p, _ := agyParse(v); return p.Email }
	if on() != "b@x.com" || !agyGuardActive() {
		t.Fatalf("agy on %q, guard %v", on(), agyGuardActive())
	}
	unified.setRaw(agyUnifiedValue("u@x.com", "ru", "renewed", time.Now().Add(time.Hour)))
	if err := s.setFlag(true); err != nil {
		t.Fatal(err)
	}
	waitForCondition(t, 2*time.Second, func() bool { return on() == "b@x.com" && !agyFlagged(s.flag) }, "the guard to put b@x.com back")

	unified.setRaw(agyUnifiedValue("d@x.com", "rd", "acc-d", time.Now().Add(time.Hour)))
	if err := s.setFlag(true); err != nil {
		t.Fatal(err)
	}
	waitForCondition(t, 2*time.Second, func() bool { return !agyGuardActive() }, "the guard to stop for the user's own sign-in")
	if on() != "d@x.com" {
		t.Fatalf("agy on %q", on())
	}
	if tl := AgyActiveTimeline(time.Time{}); tl[len(tl)-1].User != "d@x.com" {
		t.Fatalf("timeline: %+v", tl)
	}
}

// The app signed in to another account in the entry from before, which the
// switch writes over: its renewal there is put back too, not taken for the
// user's own sign-in.
func TestAgyGuardKnowsTheOtherEntrysSignIn(t *testing.T) {
	_, s, legacy, _ := agyUnifiedWorld(t, agyValue("old@x.com", "ro", "acc-o", time.Now().Add(time.Hour)))
	agyDesktop(false)
	agyFamily = func(context.Context) ([]proc.Kin, error) {
		return []proc.Kin{{PID: 20, PPID: 1, Args: `C:\Users\me\AppData\Local\agy\bin\agy.exe`}}, nil
	}
	if err := SwitchAgyLogin("b@x.com"); err != nil {
		t.Fatal(err)
	}
	legacy.setRaw(agyValue("old@x.com", "ro", "renewed-o", time.Now().Add(time.Hour)))
	waitForCondition(t, 2*time.Second, func() bool {
		v, _ := s.Read(context.Background())
		p, _ := agyParse(v)
		return p.Email == "b@x.com"
	}, "the guard to put b@x.com back")
	if !agyGuardActive() {
		t.Fatal("the guard took the renewal for the user's own sign-in and stopped")
	}
}
