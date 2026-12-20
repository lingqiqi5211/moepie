package provider

import (
	"context"
	"encoding/json"
	"errors"
	"strings"
	"testing"
	"time"

	"github.com/yetone/magpie/internal/proc"
)

// A switch writes agy's entry from before for every agy, and the unified
// sign-in magpie keeps for the account, with its flag, for newer agy and
// the Antigravity app (agy_unified.go).

// agyBoth is what old agy (the entry from before) and newer agy (the entry
// the flag has it read) are signed in to.
func agyBoth(t *testing.T, s agySlots) (old, newer agyStored) {
	t.Helper()
	ctx := context.Background()
	lv, _ := s.legacy.Read(ctx)
	nv, _ := s.Read(ctx)
	old, _ = agyParse(lv)
	newer, _ = agyParse(nv)
	return old, newer
}

// isRenewed says raw is want, a unified sign-in, as agyWorld's Google
// renews it through agy's unified client.
func isRenewed(raw, want string) bool {
	n, ok := agyUnifiedOf(raw)
	w, _ := agyParse(want)
	return ok && sameAgySignIn(raw, want) && n.accessToken() == "fresh-"+w.refreshToken()
}

// keepUnified keeps v as its account's unified sign-in, as a capture or an
// import would.
func keepUnified(t *testing.T, v string) {
	t.Helper()
	if _, status, err := setAgyUnified(v); err != nil || status != "updated" {
		t.Fatalf("setAgyUnified = %q, %v", status, err)
	}
}

// (a) b@x.com's unified sign-in kept: the switch writes it to the unified
// entry and makes the flag, and b's own to the entry from before, so old
// agy and newer agy (and the app) are both on b, wherever the app is.
func TestAgySwitchWritesTheUnifiedSignInItKeeps(t *testing.T) {
	for _, c := range []struct {
		name    string
		flag    bool
		desktop *bool
	}{{"flag there, app can't be told", true, nil}, {"flag gone (main's switch), app not installed", false, new(false)}, {"flag there, app installed", true, new(true)}} {
		t.Run(c.name, func(t *testing.T) {
			old := agyValue("old@x.com", "ro", "acc-o", time.Now().Add(time.Hour))
			_, s, _, unified := agyUnifiedWorld(t, old)
			if !c.flag {
				if err := s.setFlag(false); err != nil {
					t.Fatal(err)
				}
			}
			if c.desktop != nil {
				agyDesktop(*c.desktop)
			}
			ub := agyUnifiedValue("b@x.com", "ru-b", "acc-ub", time.Now().Add(-time.Hour))
			keepUnified(t, ub)
			if err := SwitchAgyLogin("b@x.com"); err != nil {
				t.Fatal(err)
			}
			if !isRenewed(unified.getRaw(), ub) || !agyFlagged(s.flag) {
				t.Fatalf("unified entry %q, flag %v", unified.getRaw(), agyFlagged(s.flag))
			}
			o, n := agyBoth(t, s)
			if o.Email != "b@x.com" || o.refreshToken() != "rb" || o.accessToken() != "fresh-rb" {
				t.Fatalf("old agy reads %+v", o)
			}
			if n.Email != "b@x.com" || n.refreshToken() != "ru-b" {
				t.Fatalf("newer agy reads %+v", n)
			}
			if _, ok := AgyUnifiedMissing("b@x.com", time.Time{}); ok {
				t.Fatal("a switch that wrote both says one was left")
			}
		})
	}
}

// (b) No unified sign-in for b@x.com and no Antigravity app here: the flag
// is taken away, so newer agy reads b's sign-in from before too; the
// unified entry is left as it is.
func TestAgySwitchWithoutUnifiedNoAppTakesTheFlag(t *testing.T) {
	_, s, _, unified := agyUnifiedWorld(t, "")
	uv := unified.getRaw()
	agyDesktop(false)
	if err := SwitchAgyLogin("b@x.com"); err != nil {
		t.Fatal(err)
	}
	o, n := agyBoth(t, s)
	if agyFlagged(s.flag) || o.Email != "b@x.com" || n.Email != "b@x.com" || n.refreshToken() != "rb" {
		t.Fatalf("flag %v; old agy %+v, newer agy %+v", agyFlagged(s.flag), o, n)
	}
	if unified.getRaw() != uv || unified.writeCount() != 0 {
		t.Fatal("the unified entry was written")
	}
	if _, ok := AgyUnifiedMissing("b@x.com", time.Time{}); ok {
		t.Fatal("a notice with no app to stay behind")
	}
}

// (c) No unified sign-in for b@x.com, the Antigravity app installed or no
// telling: only the entry from before is written; the flag and the unified
// entry stay, so the app (which takes unified sign-ins alone) keeps its
// user signed in. The switch is done, and says what stayed behind.
func TestAgySwitchWithoutUnifiedLeavesTheAppItsSignIn(t *testing.T) {
	for _, desk := range []*bool{nil, new(true)} {
		for _, flag := range []bool{true, false} {
			_, s, legacy, unified := agyUnifiedWorld(t, agyValue("old@x.com", "ro", "acc-o", time.Now().Add(time.Hour)))
			if desk != nil {
				agyDesktop(*desk)
			}
			if !flag {
				if err := s.setFlag(false); err != nil {
					t.Fatal(err)
				}
			}
			uv := unified.getRaw()
			if err := SwitchAgyLogin("b@x.com"); err != nil {
				t.Fatal(err)
			}
			if o, _ := agyParse(legacy.getRaw()); o.Email != "b@x.com" || o.refreshToken() != "rb" {
				t.Fatalf("the entry from before holds %+v", o)
			}
			if unified.getRaw() != uv || unified.writeCount() != 0 || agyFlagged(s.flag) != flag {
				t.Fatalf("desktop %v flag %v: unified %d writes, flag now %v", desk != nil, flag, unified.writeCount(), agyFlagged(s.flag))
			}
			// with the flag, newer agy still reads the unified entry
			newAgy, ok := AgyUnifiedMissing("B@x.com", time.Time{})
			if !ok || newAgy != flag {
				t.Fatalf("flag %v: notice %v, %v", flag, newAgy, ok)
			}
			// a caller that began after it isn't told of another's switch
			if _, ok := AgyUnifiedMissing("b@x.com", time.Now().Add(time.Second)); ok {
				t.Fatal("an earlier switch's notice told to a later caller")
			}
			if ls := Logins("antigravity"); ls[0].User != "b@x.com" || !ls[0].Active || AgySwitchedAt().IsZero() {
				t.Fatalf("the switch wasn't counted: %+v", ls)
			}
		}
	}
}

// (d) The unified sign-in agy reads is kept with its magpie account when a
// switch finds it, the one kept before written over; a switch back to that
// account puts it in the unified entry.
func TestAgySwitchKeepsTheUnifiedSignInItFinds(t *testing.T) {
	w := agyWorld(t)
	_ = w
	auth := func(rt string) json.RawMessage {
		b, _ := json.Marshal(googleAuth{AccessToken: "acc-" + rt, RefreshToken: rt, Expiry: time.Now().Add(time.Hour).UnixMilli()})
		return b
	}
	if err := writeLogins([]savedLogin{
		{Agent: "antigravity", User: "a@x.com", Auth: auth("ra"), First: true, On: true},
		{Agent: "antigravity", User: "b@x.com", Auth: auth("rb"), On: true},
		{Agent: "antigravity", User: "c@x.com", Auth: auth("rc"), On: true},
	}); err != nil {
		t.Fatal(err)
	}
	keepUnified(t, agyUnifiedValue("b@x.com", "ru-b-old", "acc-old", time.Now().Add(-time.Hour)))
	ub := agyUnifiedValue("b@x.com", "ru-b", "acc-ub", time.Now().Add(time.Hour))
	s, legacy, unified := agySlotsHere(t, "", ub, true)
	agyKeyringHere = func() (agyKeyring, error) { return s, nil }

	// agy (or the app) on b's unified sign-in; magpie switches to c, which
	// has none: b's is kept, the newer one in place of the old
	if err := SwitchAgyLogin("c@x.com"); err != nil {
		t.Fatal(err)
	}
	if got := agyUnifiedSaved("b@x.com"); got != ub {
		t.Fatalf("b's unified sign-in kept = %q", got)
	}
	if unified.getRaw() != ub {
		t.Fatal("the unified entry was written")
	}
	// the user signs in to c once in the app
	uc := agyUnifiedValue("c@x.com", "ru-c", "acc-uc", time.Now().Add(time.Hour))
	unified.setRaw(uc)
	// back to b: c's is kept, and b's goes where newer agy and the app read
	if err := SwitchAgyLogin("b@x.com"); err != nil {
		t.Fatal(err)
	}
	if agyUnifiedSaved("c@x.com") != uc {
		t.Fatal("c's unified sign-in wasn't kept")
	}
	if !isRenewed(unified.getRaw(), ub) || !agyFlagged(s.flag) {
		t.Fatalf("unified entry %q, flag %v", unified.getRaw(), agyFlagged(s.flag))
	}
	if o, _ := agyParse(legacy.getRaw()); o.Email != "b@x.com" || o.refreshToken() != "rb" {
		t.Fatalf("old agy reads %+v", o)
	}
	// and to c again: its kept one, never a capture of a sign-in it isn't
	if err := SwitchAgyLogin("c@x.com"); err != nil {
		t.Fatal(err)
	}
	if !isRenewed(unified.getRaw(), uc) || !isRenewed(agyUnifiedSaved("b@x.com"), ub) {
		t.Fatalf("unified entry %q", unified.getRaw())
	}
}

// agy on b's sign-in from before, magpie keeping b's unified one: picking
// b isn't "already there" while the app may read another; both are written.
func TestAgySwitchPutsTheUnifiedSignInBesideTheOneAgyReads(t *testing.T) {
	_, s, _, unified := agyUnifiedWorld(t, agyValue("b@x.com", "rb", "acc-b", time.Now().Add(time.Hour)))
	if err := s.setFlag(false); err != nil {
		t.Fatal(err)
	}
	ub := agyUnifiedValue("b@x.com", "ru-b", "acc-ub", time.Now().Add(time.Hour))
	keepUnified(t, ub)
	if err := SwitchAgyLogin("b@x.com"); err != nil {
		t.Fatal(err)
	}
	if !isRenewed(unified.getRaw(), ub) || !agyFlagged(s.flag) {
		t.Fatalf("unified %q, flag %v", unified.getRaw(), agyFlagged(s.flag))
	}
}

// agyWriteFails is a stand-in entry whose write of a value fail takes is
// refused, the value left as it was.
type agyWriteFails struct {
	*agyFakeKeyring
	fail func(string) bool
}

func (k agyWriteFails) Write(ctx context.Context, v string) error {
	if k.fail(v) {
		return errors.New("refused")
	}
	return k.agyFakeKeyring.Write(ctx, v)
}

// (e) A switch that fails partway puts back both entries and the flag as
// they were; an entry that was empty can't be emptied, so the flag points
// agy at the one its sign-in is in.
func TestAgyFailedSwitchPutsBackBothEntriesAndTheFlag(t *testing.T) {
	old := agyValue("old@x.com", "ro", "acc-o", time.Now().Add(time.Hour))
	uv := agyUnifiedValue("u@x.com", "ru", "acc-u", time.Now().Add(time.Hour))
	ub := agyUnifiedValue("b@x.com", "ru-b", "acc-ub", time.Now().Add(time.Hour))
	for _, c := range []struct {
		name            string
		legacy, unified string
		flag, flagAfter bool
		corrupt         bool // the entry from before keeps another sign-in, found on reading back
		reads           string
	}{
		{"unified write refused, agy on its unified one", old, uv, true, true, false, uv},
		{"unified write refused, agy on the one from before", old, "", false, false, false, old},
		// agy read the unified entry for want of the other, now b's: the
		// flag has it read the unified one again
		{"unified write refused, the entry from before empty", "", uv, false, true, false, uv},
		// the unified entry, empty before, keeps b's: the flag goes
		{"read back wrong, the unified entry was empty", old, "", true, false, true, old},
	} {
		t.Run(c.name, func(t *testing.T) {
			_ = agyWorld(t)
			l, u := &agyFakeKeyring{value: c.legacy}, &agyFakeKeyring{value: c.unified}
			if c.corrupt {
				l.keeps = func(v string) string {
					if strings.Contains(v, "fresh-rb") {
						return agyValue("wrong@x.com", "r-wrong", "acc-w", time.Now().Add(time.Hour))
					}
					return v
				}
			}
			s := agySlots{legacy: l, unified: agyWriteFails{u, func(v string) bool { return !c.corrupt && strings.Contains(v, "ru-b") }}, flag: agyUnifiedFlag(t.TempDir())}
			if c.flag {
				if err := s.setFlag(true); err != nil {
					t.Fatal(err)
				}
			}
			agyKeyringHere = func() (agyKeyring, error) { return s, nil }
			keepUnified(t, ub)
			if err := SwitchAgyLogin("b@x.com"); err == nil {
				t.Fatal("the switch went through")
			}
			if c.legacy != "" && l.getRaw() != c.legacy {
				t.Fatalf("the entry from before = %q", l.getRaw())
			}
			if c.unified != "" && u.getRaw() != c.unified {
				t.Fatalf("the unified entry = %q", u.getRaw())
			}
			if got, err := s.Read(context.Background()); err != nil || got != c.reads {
				t.Fatalf("agy reads %q, %v (flag %v)", got, err, agyFlagged(s.flag))
			}
			if agyFlagged(s.flag) != c.flagAfter {
				t.Fatalf("the flag is %v, was %v", agyFlagged(s.flag), c.flag)
			}
			if ls := Logins("antigravity"); ls[0].User != "a@x.com" {
				t.Fatalf("a failed switch moved magpie's pick: %+v", ls)
			}
		})
	}
}

// (f) An older process writing a replaced sign-in back into either entry,
// or taking the flag away as agy 1.5.30 does saving one from before, gets
// the whole switch put back: both of b's sign-ins and the flag.
func TestAgyGuardPutsBackBothEntriesAndTheFlag(t *testing.T) {
	old := agyValue("old@x.com", "ro", "acc-o", time.Now().Add(time.Hour))
	_, s, legacy, unified := agyUnifiedWorld(t, old)
	agyFamily = func(context.Context) ([]proc.Kin, error) {
		return []proc.Kin{{PID: 20, PPID: 1, Args: `C:\Users\me\AppData\Local\agy\bin\agy.exe`}}, nil
	}
	ub := agyUnifiedValue("b@x.com", "ru-b", "acc-ub", time.Now().Add(time.Hour))
	keepUnified(t, ub)
	if err := SwitchAgyLogin("b@x.com"); err != nil {
		t.Fatal(err)
	}
	if !agyGuardActive() {
		t.Fatal("no guard while agy runs")
	}
	whole := func() bool {
		o, n := agyBoth(t, s)
		return o.Email == "b@x.com" && o.refreshToken() == "rb" && isRenewed(unified.getRaw(), ub) && n.refreshToken() == "ru-b" && agyFlagged(s.flag)
	}
	// old agy renews its sign-in from before, newer agy saving one from
	// before takes the flag with it
	legacy.setRaw(agyValue("old@x.com", "ro", "renewed-o", time.Now().Add(time.Hour)))
	if err := s.setFlag(false); err != nil {
		t.Fatal(err)
	}
	waitForCondition(t, 2*time.Second, whole, "the guard to put b back in both entries, with the flag")
	// newer agy renews the unified sign-in it was on
	unified.setRaw(agyUnifiedValue("u@x.com", "ru", "renewed-u", time.Now().Add(time.Hour)))
	waitForCondition(t, 2*time.Second, whole, "the guard to put b's unified sign-in back")
	if !agyGuardActive() {
		t.Fatal("the guard took a write-back for the user's own sign-in")
	}
	// a sign-in to another account in either entry is the user's own
	unified.setRaw(agyUnifiedValue("d@x.com", "rd", "acc-d", time.Now().Add(time.Hour)))
	waitForCondition(t, 2*time.Second, func() bool { return !agyGuardActive() }, "the guard to stop for the user's own sign-in")
	if isRenewed(unified.getRaw(), ub) {
		t.Fatal("the guard wrote over the user's own sign-in")
	}
}

// With the app's unified sign-in left (no unified one for b), the guard
// holds only the entry from before: the app renewing its own isn't a
// write-back, and the flag and unified entry stay the app's.
func TestAgyGuardLeavesTheAppsUnifiedSignIn(t *testing.T) {
	_, s, legacy, unified := agyUnifiedWorld(t, agyValue("old@x.com", "ro", "acc-o", time.Now().Add(time.Hour)))
	agyDesktop(true)
	agyFamily = func(context.Context) ([]proc.Kin, error) {
		return []proc.Kin{{PID: 20, PPID: 1, Args: `C:\Users\me\AppData\Local\agy\bin\agy.exe`}}, nil
	}
	if err := SwitchAgyLogin("b@x.com"); err != nil {
		t.Fatal(err)
	}
	renewed := agyUnifiedValue("u@x.com", "ru", "renewed-u", time.Now().Add(time.Hour))
	unified.setRaw(renewed)
	legacy.setRaw(agyValue("old@x.com", "ro", "renewed-o", time.Now().Add(time.Hour)))
	waitForCondition(t, 2*time.Second, func() bool {
		o, _ := agyParse(legacy.getRaw())
		return o.Email == "b@x.com"
	}, "the guard to put b back in the entry from before")
	if unified.getRaw() != renewed || !agyFlagged(s.flag) || !agyGuardActive() {
		t.Fatalf("the app's sign-in was touched (flag %v, guard %v)", agyFlagged(s.flag), agyGuardActive())
	}
}
