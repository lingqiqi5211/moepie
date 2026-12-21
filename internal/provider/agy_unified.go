package provider

import (
	"context"
	"encoding/json"
	"errors"
	"log"
	"strings"
	"sync"
	"time"
)

// agy 1.5.30 and later, and the Antigravity desktop app, read a unified
// sign-in (agySlots): agy CLI of any version still takes the entry from
// before (Antigravity's own OAuth client), while the new desktop app takes
// unified sign-ins alone. magpie delegates Antigravity unified sign-in and
// token renewal to the locally installed `agy` CLI (agy_cli_signin.go,
// carrying no unified client secret of its own), keeps each account's
// unified sign-in in agy's shape (savedLogin.AgyUnified, also captured when
// a switch finds agy signed in to one of its accounts that way, or imported
// from agy's keyring JSON), and serves unified-only accounts through AI
// Code (agy_aicode.go). A switch writes the unified entry with its flag
// (and the older entry too when the account has a sign-in on Antigravity's
// own client, leaving it alone otherwise).
//
// A switch to an older account magpie holds no unified sign-in for writes the
// older entry alone. Where the app isn't installed the flag is taken away,
// so newer agy reads that entry too; where it is, or that can't be told,
// the flag and the unified entry stay, and newer agy and the app stay on
// the account they had until the user signs in to this one once in agy or
// the app (AgyUnifiedMissing says so). Signed out of its unified sign-in
// by a switch, the app signed its user out (the reporter's case).

// AgyDesktopInstalled says the Antigravity desktop app is installed on
// this computer; the agent package sets it at start. Nil is "can't be
// told", taken as installed: the flag that newer agy and the app read the
// unified entry by is left.
var AgyDesktopInstalled func() bool

// agyDesktopNotThere is whether the Antigravity app is known not to be
// installed here.
func agyDesktopNotThere() bool {
	f := AgyDesktopInstalled
	return f != nil && !f()
}

// agyNoticeState is the account the last switch of agy's sign-in went to
// without a unified sign-in while newer agy or the app may stay on another.
var agyNoticeState struct {
	sync.Mutex
	user   string
	newAgy bool
	at     time.Time
}

func noteAgyUnifiedMissing(user string, newAgy bool) {
	agyNoticeState.Lock()
	agyNoticeState.user, agyNoticeState.newAgy, agyNoticeState.at = user, newAgy, time.Now()
	agyNoticeState.Unlock()
}

// AgyUnifiedMissing says whether the last switch of agy's sign-in, to
// user, wrote only the entry agy 1.5.29 and before read, user having no
// unified sign-in in magpie while the Antigravity app is (or may be)
// installed: the app stays on the account it had until user signs in once
// in agy or the app, and with newAgy newer agy does too (it still reads
// the unified entry). ok is false when that switch left neither behind,
// or was made before since (another's, not the caller's own).
func AgyUnifiedMissing(user string, since time.Time) (newAgy, ok bool) {
	agyNoticeState.Lock()
	defer agyNoticeState.Unlock()
	if agyNoticeState.user == "" || !strings.EqualFold(agyNoticeState.user, user) || agyNoticeState.at.Before(since) {
		return false, false
	}
	return agyNoticeState.newAgy, true
}

// agyUnifiedOf is the unified sign-in in raw, the account it is of, when
// it is one magpie can keep: of agy's unified track, with a refresh token
// and the account named.
func agyUnifiedOf(raw string) (agyStored, bool) {
	if !agyUnified(raw) {
		return agyStored{}, false
	}
	s, err := agyParse(raw)
	if err != nil || s.Email == "" || s.refreshToken() == "" {
		return agyStored{}, false
	}
	return s, true
}

// agyUnifiedSaved is the unified sign-in magpie keeps for its Antigravity
// account user, "" for none.
func agyUnifiedSaved(user string) string {
	loginsMu.Lock()
	defer loginsMu.Unlock()
	ls := sharedLogins()
	i := pickSaved(ls, func(l savedLogin) bool { return l.Agent == "antigravity" && strings.EqualFold(l.User, user) })
	if i < 0 {
		return ""
	}
	raw := ls[i].AgyUnified
	if s, ok := agyUnifiedOf(raw); !ok || !strings.EqualFold(s.Email, user) {
		return ""
	}
	return raw
}

// errAgyUnifiedNoAccount is a unified sign-in of an account magpie hasn't.
var errAgyUnifiedNoAccount = errors.New("no Antigravity account for it")

// setAgyUnified keeps raw, a unified sign-in, with the Antigravity account
// it is of: "updated", or "exists" when that account has this very one
// already. errAgyUnifiedNoAccount when magpie has no account of its email.
func setAgyUnified(raw string) (user, status string, err error) {
	return storeAgyUnified(raw, "")
}

// A background renewal can finish after an import or a new sign-in.
// Check its original refresh token under the lock that protects the write.
func storeAgyUnified(raw, renewing string) (user, status string, err error) {
	s, ok := agyUnifiedOf(raw)
	if !ok {
		return "", "", errors.New("not a unified sign-in of agy's")
	}
	loginsMu.Lock()
	defer loginsMu.Unlock()
	ls := readLogins()
	i := pickSaved(ls, func(l savedLogin) bool {
		return l.Agent == "antigravity" && strings.EqualFold(l.User, s.Email) && !l.own()
	})
	if i < 0 {
		return "", "", errAgyUnifiedNoAccount
	}
	if renewing != "" {
		current, _ := agyUnifiedOf(ls[i].AgyUnified)
		active := current.refreshToken()
		if ls[i].AgyUnified == "" {
			if g, ok := googleSaved("antigravity", ls[i]); ok && g.app.unified() {
				active = g.auth.RefreshToken
			}
		}
		if active != renewing {
			return ls[i].User, "skipped", nil
		}
	}
	if ls[i].AgyUnified == raw {
		return ls[i].User, "exists", nil
	}
	ls[i].AgyUnified = raw
	if err := writeLogins(ls); err != nil {
		return "", "", err
	}
	return ls[i].User, "updated", nil
}

// keepAgyUnified keeps live, what agy reads, with the magpie account it
// is of when it is a unified sign-in: the one kept before is written over,
// so one agy or the app renewed or signed in to again stays the newest.
func keepAgyUnified(live string) {
	if _, ok := agyUnifiedOf(live); !ok {
		return
	}
	user, status, err := setAgyUnified(live)
	switch {
	case errors.Is(err, errAgyUnifiedNoAccount):
	case err != nil:
		log.Printf("agy: couldn't keep agy's unified sign-in: %v", err)
	case status == "updated":
		log.Printf("agy: kept the unified sign-in agy has for %s", user)
	}
}

// sameAgySignIn says two stored sign-ins are one: the same account and
// refresh token.
func sameAgySignIn(a, b string) bool {
	x, err1 := agyParse(a)
	y, err2 := agyParse(b)
	return err1 == nil && err2 == nil && x.refreshToken() != "" &&
		strings.EqualFold(x.Email, y.Email) && x.refreshToken() == y.refreshToken()
}

// agyFlagWant is what a switch does with the flag that has agy 1.5.30 and
// later read the unified entry.
type agyFlagWant int

const (
	agyFlagLeave agyFlagWant = iota
	agyFlagOn
	agyFlagOff
)

// agyTarget is what a switch puts in agy's sign-in store, and what the
// guard holds it to: legacy, the sign-in for the entry from before 1.5.30
// (the whole store where it has only one); unified, the unified sign-in
// for the unified entry; flag, the flag. An entry with "" is left as it is.
type agyTarget struct {
	legacy, unified string
	flag            agyFlagWant
}

// rts are the refresh tokens of the sign-ins in t.
func (t agyTarget) rts() map[string]bool {
	out := map[string]bool{}
	for _, v := range []string{t.legacy, t.unified} {
		if s, err := agyParse(v); err == nil && s.refreshToken() != "" {
			out[s.refreshToken()] = true
		}
	}
	return out
}

// apply writes t to kr: the older entry, then the unified one, then the
// flag, so agy never reads the flag before the sign-in it points at.
func (t agyTarget) apply(ctx context.Context, kr agyKeyring) error {
	s, ok := kr.(agySlots)
	if !ok {
		return kr.Write(ctx, firstNonEmpty(t.legacy, t.unified))
	}
	if t.legacy != "" {
		if err := s.legacy.Write(ctx, t.legacy); err != nil {
			return err
		}
	}
	if t.unified != "" {
		if err := s.unified.Write(ctx, t.unified); err != nil {
			return err
		}
	}
	switch t.flag {
	case agyFlagOn:
		return s.setFlag(true)
	case agyFlagOff:
		return s.setFlag(false)
	}
	return nil
}

// holds says whether kr holds t, read back: each entry t writes has its
// sign-in, and the flag is as t has it.
func (t agyTarget) holds(ctx context.Context, kr agyKeyring) error {
	kept := func(k agyKeyring, want string) error {
		v, err := k.Read(ctx)
		if err != nil {
			return err
		}
		if !sameAgySignIn(v, want) {
			return errors.New("it holds another sign-in")
		}
		return nil
	}
	s, ok := kr.(agySlots)
	if !ok {
		return kept(kr, firstNonEmpty(t.legacy, t.unified))
	}
	if t.legacy != "" {
		if err := kept(s.legacy, t.legacy); err != nil {
			return err
		}
	}
	if t.unified != "" {
		if err := kept(s.unified, t.unified); err != nil {
			return err
		}
	}
	if t.flag == agyFlagLeave {
		return nil
	}
	on, err := s.onUnified()
	if err != nil {
		return err
	}
	if on != (t.flag == agyFlagOn) {
		return errors.New("the flag agy reads its unified sign-in by isn't as written")
	}
	return nil
}

// agyLook is what the guard finds in agy's sign-in store.
type agyLook int

const (
	agyLookHeld    agyLook = iota // what the guard holds it to
	agyLookBack                   // a sign-in a switch wrote over, written back
	agyLookOutside                // a sign-in to another account, the user's own
)

// look reads what of kr the guard holds to t: the entries t wrote, and the
// unified entry too when the flag t took away is back (newer agy reads it
// then). An entry holding a sign-in replaced lists is one written back;
// one holding neither t's nor those, the user's own sign-in; the flag t
// made gone, written back too. An entry with nothing in it says nothing.
func (t agyTarget) look(ctx context.Context, kr agyKeyring, replaced map[string]bool) (agyLook, agyStored, error) {
	var ks []agyKeyring
	flagBack := false
	if s, ok := kr.(agySlots); ok {
		on, err := s.onUnified()
		if err != nil {
			return agyLookHeld, agyStored{}, err
		}
		if t.legacy != "" {
			ks = append(ks, s.legacy)
		}
		if t.unified != "" || (t.flag == agyFlagOff && on) {
			ks = append(ks, s.unified)
		}
		flagBack = t.flag == agyFlagOn && !on
	} else {
		ks = append(ks, kr)
	}
	mine := t.rts()
	found, back := agyLookHeld, agyStored{}
	read := 0
	for _, k := range ks {
		v, err := k.Read(ctx)
		if errors.Is(err, errAgyNoEntry) {
			continue
		}
		if err != nil {
			return agyLookHeld, agyStored{}, err
		}
		read++
		cur, err := agyParse(v)
		if err != nil {
			continue
		}
		switch rt := cur.refreshToken(); {
		case mine[rt]:
		case replaced[rt]:
			found, back = agyLookBack, cur
		default:
			return agyLookOutside, cur, nil
		}
	}
	if read == 0 && len(ks) > 0 && !flagBack {
		return agyLookHeld, agyStored{}, errAgyNoEntry
	}
	if flagBack && found == agyLookHeld {
		found = agyLookBack
	}
	return found, back, nil
}

// agyUnifiedJSON is a unified sign-in as agy 1.6.1 stores it (its
// antigravity-oauth-token-unified, keyring entry antigravity-unified), the
// fields in its order. tier_display_name is the plan's name ("Google AI
// Pro"), left out when not known.
type agyUnifiedJSON struct {
	Token struct {
		AccessToken  string `json:"access_token"`
		TokenType    string `json:"token_type"`
		RefreshToken string `json:"refresh_token"`
		Expiry       string `json:"expiry,omitempty"`
	} `json:"token"`
	AuthMethod string `json:"auth_method"`
	Unified    bool   `json:"unified"`
	Email      string `json:"id_token_email"`
	Tier       string `json:"tier_display_name,omitempty"`
}

// agyUnifiedPayload is a's sign-in, of agy's unified client, for user on
// plan, in agy's own shape: the expiry in local time, as agy writes it.
func agyUnifiedPayload(user, plan string, a googleAuth) (string, error) {
	if a.RefreshToken == "" {
		return "", errors.New("its sign-in can't be renewed: sign in to it again")
	}
	var v agyUnifiedJSON
	v.Token.AccessToken, v.Token.TokenType, v.Token.RefreshToken = a.AccessToken, "Bearer", a.RefreshToken
	if a.Expiry > 0 {
		v.Token.Expiry = time.UnixMilli(a.Expiry).Local().Format(time.RFC3339Nano)
	}
	v.AuthMethod, v.Unified, v.Email, v.Tier = "consumer", true, user, plan
	b, err := json.Marshal(v)
	return string(b), err
}

// addAgyUnifiedLogin keeps a sign-in of agy's unified client, a, for the
// Antigravity account user: raw, in agy's shape, as its unified sign-in. A
// new account serves on it; one magpie has keeps the sign-in it serves on
// when that is Antigravity's own client's (the temporary legacy choice's,
// or one from before) and Google hasn't refused it, and takes a in place of
// an older unified one or a refused one.
func addAgyUnifiedLogin(user, plan string, a googleAuth, raw string) error {
	auth, err := json.Marshal(a)
	if err != nil {
		return err
	}
	loginsMu.Lock()
	ls := readLogins()
	i := pickSaved(ls, func(l savedLogin) bool {
		return l.Agent == "antigravity" && strings.EqualFold(l.User, user) && !l.own()
	})
	if i < 0 {
		loginsMu.Unlock()
		return addSideLogin(savedLogin{Agent: "antigravity", User: user, Plan: plan, Auth: auth, AgyUnified: raw}, "", func(savedLogin) {})
	}
	var old googleAuth
	_ = json.Unmarshal(ls[i].Auth, &old)
	serves := old.RefreshToken == "" || old.Client == agyClientUnified || strings.HasPrefix(ls[i].Refused, revokedPrefix)
	ls[i].AgyUnified, ls[i].Seen = raw, time.Now().UTC().Truncate(time.Second)
	if serves {
		ls[i].Auth = auth
		if plan != "" {
			ls[i].Plan = plan
		}
		if strings.HasPrefix(ls[i].Refused, revokedPrefix) {
			ls[i].Lapsed, ls[i].Refused = "", ""
		}
	}
	err = writeLogins(ls)
	loginsMu.Unlock()
	if err == nil && serves {
		StaleAllowance("antigravity", user)
	}
	return err
}

// agyUnifiedOwner is the name magpie's Antigravity account of email goes
// by, "" for none.
func agyUnifiedOwner(email string) string {
	loginsMu.Lock()
	defer loginsMu.Unlock()
	ls := sharedLogins()
	if i := pickSaved(ls, func(l savedLogin) bool { return l.Agent == "antigravity" && strings.EqualFold(l.User, email) }); i >= 0 {
		return ls[i].User
	}
	return ""
}
