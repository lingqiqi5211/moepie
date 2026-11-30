package provider

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"log"
	"net/url"
	"os"
	"path/filepath"
	"strings"
	"time"

	"github.com/yetone/magpie/internal/proc"
	"github.com/yetone/magpie/internal/settings"
)

// Switching agy's own account (#1908) for the built-in Antigravity provider:
// when an Antigravity account is in switch-only mode (Provider.SwitchOnly or
// per-account AccountModeSwitch), or when switched explicitly from the Agents
// row's agy account picker (SwitchAgyLogin), picking it writes its Google
// sign-in into agy's keyring entry (service "gemini", user "antigravity"),
// which both agy CLI and the Antigravity 2.x desktop app read.
//
// Step by step, refused at the first failure:
//  1. read the live keyring value (an unreadable keyring is unknown, refused);
//  2. if agy already holds this exact account and refresh token, only update
//     logins.json's order;
//  3. refuse while a conversation was written in the last minute
//     (agyTurnUnderWay) or while agy / the Antigravity app is running on the
//     keyring (agyQuitFirst, since a running process keeps its old account in
//     memory and writes it back over the switch);
//  4. renew the picked account's access token with Google first using
//     antigravityApp's OAuth client (the same client agy uses);
//  5. back up what the keyring currently holds to 0600 agy-keyring-backup.json;
//  6. write the keyring in place and read it back to verify id_token_email and
//     refresh_token, rolling back to the backup on mismatch or logins.json
//     update failure.

// agyFamily and agyEnvOf are how agy's processes are listed and told apart;
// a test stands in for them.
var (
	agyFamily = proc.Family
	agyEnvOf  = proc.EnvOf
)

// agyBusyWindow is how recently a conversation written to counts as a
// turn under way.
var agyBusyWindow = time.Minute

// agyProcKind is "agy" for the agy CLI, "app" for the Antigravity app's
// main process, "" for anything else: its helpers (--type=…) and the
// language server it ships end with it.
func agyProcKind(args string) string {
	exe, rest := args, ""
	if strings.HasPrefix(exe, `"`) {
		if i := strings.Index(exe[1:], `"`); i >= 0 {
			exe, rest = exe[1:1+i], exe[2+i:]
		}
	} else if i := strings.IndexByte(exe, ' '); i >= 0 {
		exe, rest = exe[:i], exe[i:]
	}
	low := strings.ToLower(strings.ReplaceAll(exe, `\`, "/"))
	base := low[strings.LastIndexByte(low, '/')+1:]
	if base == "agy" || base == "agy.exe" {
		return "agy"
	}
	if strings.Contains(rest, "--type=") {
		return ""
	}
	// macOS: Antigravity.app/Contents/MacOS/…; Windows:
	// %LOCALAPPDATA%\Programs\antigravity\Antigravity.exe; Linux:
	// …/antigravity/antigravity
	if strings.Contains(low, "/antigravity.app/contents/macos/") ||
		base == "antigravity.exe" && strings.Contains(low, "/antigravity/") ||
		base == "antigravity" && strings.Contains(low, "/antigravity/") {
		return "app"
	}
	return ""
}

// AgyRunning is what runs on agy's own sign-in now: the Antigravity
// app, and agy CLIs by pid. As a switch's refusal it names them for the
// user to quit; the GUI says the same in the reader's language (code
// agy_running).
type AgyRunning struct {
	App    bool
	PIDs   []int
	Plugin []int
}

func (r AgyRunning) none() bool { return !r.App && len(r.PIDs) == 0 && len(r.Plugin) == 0 }

func (r AgyRunning) names() []string {
	var out []string
	if r.App {
		out = append(out, "the Antigravity app")
	}
	for _, pid := range r.PIDs {
		out = append(out, fmt.Sprintf("agy (pid %d)", pid))
	}
	for _, pid := range r.Plugin {
		out = append(out, fmt.Sprintf("agy (pid %d, the Antigravity CLI plugin's, which ends by itself within ten minutes)", pid))
	}
	return out
}

func (r *AgyRunning) Error() string {
	return fmt.Sprintf("quit %s first: while it runs it keeps the account it started on, and writes it back over a switch; nothing was changed", strings.Join(r.names(), ", "))
}

// AgyUnlistedError is a switch refused because the processes couldn't be
// listed: whether agy runs is unknown.
type AgyUnlistedError struct{ Err error }

func (e *AgyUnlistedError) Error() string {
	return fmt.Sprintf("magpie couldn't tell whether agy or the Antigravity app is running (%v); nothing was changed", e.Err)
}

func (e *AgyUnlistedError) Unwrap() error { return e.Err }

func agyRunningNow(ctx context.Context) (AgyRunning, error) {
	var r AgyRunning
	ps, err := agyFamily(ctx)
	if err != nil {
		return r, err
	}
	me := os.Getpid()
	parent := make(map[int]int, len(ps))
	for _, p := range ps {
		parent[p.PID] = p.PPID
	}
	mine := func(pid int) bool {
		for i := 0; i < 64 && pid > 1; i++ {
			if pid = parent[pid]; pid == me {
				return true
			}
		}
		return false
	}
	for _, p := range ps {
		if p.PID == me {
			continue
		}
		switch agyProcKind(p.Args) {
		case "app":
			r.App = true
		case "agy":
			env, err := agyEnvOf(ctx, p.PID, "SSH_CONNECTION")
			if err == nil && env["SSH_CONNECTION"] != "" {
				continue // its sign-in is in a file under its HOME
			}
			if !mine(p.PID) {
				r.PIDs = append(r.PIDs, p.PID)
			} else if !errors.Is(err, proc.ErrNoEnv) {
				r.Plugin = append(r.Plugin, p.PID)
			}
		}
	}
	return r, nil
}

// agyQuitFirst is a switch's refusal while something runs on agy's
// sign-in (*AgyRunning): nil when nothing does. A listing that fails is
// unknown, and refused (*AgyUnlistedError).
func agyQuitFirst(ctx context.Context) error {
	r, err := agyRunningNow(ctx)
	if err != nil {
		return &AgyUnlistedError{err}
	}
	if !r.none() {
		return &r
	}
	return nil
}

// agyStored is a sign-in as agy stores it, decoded.
type agyStored struct {
	Token map[string]any `json:"token"`
	Email string         `json:"id_token_email"`
}

func agyParse(raw string) (agyStored, error) {
	var s agyStored
	if err := json.Unmarshal([]byte(raw), &s); err != nil || s.Token == nil {
		return agyStored{}, errors.New("not a sign-in agy stores")
	}
	return s, nil
}

func (s agyStored) accessToken() string  { a, _ := s.Token["access_token"].(string); return a }
func (s agyStored) refreshToken() string { r, _ := s.Token["refresh_token"].(string); return r }

// expiry is when the access token ends, zero when it doesn't say.
func (s agyStored) expiry() time.Time {
	v, _ := s.Token["expiry"].(string)
	t, err := time.Parse(time.RFC3339Nano, v)
	if err != nil || t.Year() < 2 {
		return time.Time{}
	}
	return t
}

// agyRenew has Google renew a sign-in's access token with its own
// refresh token, through Antigravity's OAuth client: the sign-in with
// the new token in it. Google turning the refresh token away means the
// account is signed out; failing to reach Google, the sign-in is taken
// as it is while its access token has a while to run.
func agyRenew(ctx context.Context, raw string) (string, error) {
	var m map[string]any
	if err := json.Unmarshal([]byte(raw), &m); err != nil {
		return "", errors.New("its sign-in can't be read")
	}
	s, err := agyParse(raw)
	if err != nil || s.refreshToken() == "" {
		return "", errors.New("its sign-in can't be renewed: sign in to it again")
	}
	form := url.Values{
		"grant_type":    {"refresh_token"},
		"refresh_token": {s.refreshToken()},
		"client_id":     {antigravityApp.clientID},
		"client_secret": {antigravityApp.clientSecret},
	}
	var fresh struct {
		AccessToken string `json:"access_token"`
		ExpiresIn   int64  `json:"expires_in"`
		TokenType   string `json:"token_type"`
	}
	err = postToken(ctx, googleTokenURL, "application/x-www-form-urlencoded", []byte(form.Encode()), &fresh)
	var refused *tokenRefused
	switch {
	case errors.As(err, &refused) && refused.status >= 400 && refused.status < 500:
		return "", fmt.Errorf("Google no longer takes its sign-in (%s): sign in to it again", refused.msg)
	case err != nil || fresh.AccessToken == "":
		if e := s.expiry(); !e.IsZero() && time.Until(e) > 5*time.Minute && s.accessToken() != "" {
			return raw, nil
		}
		return "", errors.New("magpie couldn't renew its sign-in with Google, and it has run out; try again")
	}
	tok, _ := m["token"].(map[string]any)
	tok["access_token"] = fresh.AccessToken
	if fresh.TokenType != "" {
		tok["token_type"] = fresh.TokenType
	} else if _, ok := tok["token_type"]; !ok {
		tok["token_type"] = "Bearer"
	}
	if fresh.ExpiresIn > 0 {
		tok["expires_in"] = fresh.ExpiresIn
		tok["expiry"] = time.Now().UTC().Add(time.Duration(fresh.ExpiresIn) * time.Second).Format(time.RFC3339Nano)
	}
	b, err := json.Marshal(m)
	if err != nil {
		return "", err
	}
	return string(b), nil
}

// agyTurnUnderWay is a conversation agy or the Antigravity app wrote to
// within agyBusyWindow, "" for none. A folder that can't be read tells
// nothing either way.
func agyTurnUnderWay(homes ...string) string {
	if h, err := os.UserHomeDir(); err == nil {
		homes = append([]string{h}, homes...)
	}
	since := time.Now().Add(-agyBusyWindow)
	for _, h := range homes {
		for _, app := range []string{"antigravity", "antigravity-insiders", "antigravity-cli"} {
			dir := filepath.Join(h, ".gemini", app, "conversations")
			es, err := os.ReadDir(dir)
			if err != nil {
				continue
			}
			for _, e := range es {
				n := e.Name()
				if !strings.HasSuffix(n, ".db") && !strings.HasSuffix(n, ".db-wal") {
					continue
				}
				if fi, err := e.Info(); err == nil && fi.ModTime().After(since) {
					return filepath.Join(dir, n)
				}
			}
		}
	}
	return ""
}

// agyBackupPath keeps what the keyring held before magpie last switched
// agy's account: the JSON as agy stores it, readable by the user alone.
func agyBackupPath() string { return filepath.Join(settings.Dir(), "agy-keyring-backup.json") }

// agySwitchedPath has the time magpie last switched agy's account.
func agySwitchedPath() string { return filepath.Join(settings.Dir(), "agy-switched-at") }

// AgySwitchedAt is when magpie last switched agy's account, zero for never.
func AgySwitchedAt() time.Time {
	b, err := os.ReadFile(agySwitchedPath())
	if err != nil {
		return time.Time{}
	}
	t, _ := time.Parse(time.RFC3339Nano, strings.TrimSpace(string(b)))
	return t
}

// antigravitySwitchesKeyring reports whether switching built-in Antigravity
// to user should write agy's own OS keyring entry: true whenever user is
// in switch-only mode (channel SwitchOnly or per-account AccountModeSwitch).
func antigravitySwitchesKeyring(user string) bool {
	p, err := Find("antigravity")
	return err == nil && p.Account != nil && p.Account.Agent == "antigravity" && !p.AccountServesProxy(user)
}

// agyPayloadFor builds the JSON payload agy expects in its keyring entry
// from a built-in Antigravity googleAccount.
func agyPayloadFor(g googleAccount) (string, error) {
	if g.auth.RefreshToken == "" {
		return "", errors.New("its sign-in can't be renewed: sign in to it again")
	}
	t := g.auth
	googleState.Lock()
	if cached, ok := googleState.tokens[g.auth.RefreshToken]; ok && cached.AccessToken != "" && cached.Expiry > t.Expiry {
		t = cached
	}
	googleState.Unlock()
	tok := map[string]any{
		"refresh_token": g.auth.RefreshToken,
		"token_type":    "Bearer",
	}
	if t.AccessToken != "" {
		tok["access_token"] = t.AccessToken
	}
	if t.Expiry > 0 {
		exp := time.UnixMilli(t.Expiry).UTC()
		tok["expiry"] = exp.Format(time.RFC3339Nano)
		if rem := int64(time.Until(exp).Seconds()); rem > 0 {
			tok["expires_in"] = rem
		}
	}
	b, err := json.Marshal(map[string]any{
		"token":          tok,
		"auth_method":    "consumer",
		"id_token_email": g.user,
	})
	if err != nil {
		return "", err
	}
	return string(b), nil
}

// SwitchAgyLogin writes user's built-in Antigravity sign-in into agy's OS
// keyring entry (and makes user first in logins.json), regardless of
// whether the Antigravity provider's default mode is proxy or switch.
func SwitchAgyLogin(user string) error {
	if settings.AccountDiscoveryOff() {
		return errAccountDiscoveryOff
	}
	if err := switchAntigravityAgyKeyring(user); err != nil {
		return err
	}
	servedMoved()
	return nil
}

// switchAntigravityAgyKeyring signs agy (and the Antigravity desktop app)
// in to user, one of magpie's built-in Antigravity accounts.
func switchAntigravityAgyKeyring(user string) error {
	gs := googleLogins("antigravity")
	var target *googleLogin
	ls := make([]sideLogin, 0, len(gs))
	for i := range gs {
		ls = append(ls, sideLogin{Login: gs[i].Login})
		if strings.EqualFold(gs[i].User, user) {
			target = &gs[i]
		}
	}
	if target == nil {
		return fmt.Errorf("no Antigravity account %q", user)
	}
	if target.acct.auth.RefreshToken == "" {
		return fmt.Errorf("%s: its sign-in can't be renewed: sign in to it again", target.User)
	}
	kr, err := agyKeyringHere()
	if err != nil {
		return err
	}
	live, err := kr.Read()
	switch {
	case errors.Is(err, errAgyNoEntry):
		live = ""
	case err != nil:
		return fmt.Errorf("magpie couldn't read agy's sign-in in %s, so it doesn't know who agy is signed in to; nothing was changed (%v)", kr.Where(), err)
	}
	var old agyStored
	if live != "" {
		if old, err = agyParse(live); err != nil {
			return fmt.Errorf("agy's sign-in in %s isn't one magpie can read; nothing was changed", kr.Where())
		}
		if strings.EqualFold(old.Email, target.User) && old.refreshToken() == target.acct.auth.RefreshToken {
			return switchSideLogin("antigravity", target.User, ls)
		}
	}
	if f := agyTurnUnderWay(); f != "" {
		return errors.New("agy or the Antigravity app is in the middle of a turn; switch once it has finished")
	}
	// one running keeps its account and writes it back over the switch
	lc, lcancel := context.WithTimeout(context.Background(), 20*time.Second)
	err = agyQuitFirst(lc)
	lcancel()
	if err != nil {
		return err
	}
	raw, err := agyPayloadFor(target.acct)
	if err != nil {
		return fmt.Errorf("%s: %w", target.User, err)
	}
	ctx, cancel := context.WithTimeout(ViaLogin(context.Background(), "antigravity", target.User), 30*time.Second)
	defer cancel()
	fresh, err := agyRenew(ctx, raw)
	if err != nil {
		return fmt.Errorf("%s: %w", target.User, err)
	}
	want, _ := agyParse(fresh)
	if want.Email == "" {
		want.Email = target.User
	}
	if acc := want.accessToken(); acc != "" {
		if exp := want.expiry(); !exp.IsZero() {
			googleState.Lock()
			googleState.tokens[target.acct.auth.RefreshToken] = googleAuth{
				AccessToken:  acc,
				RefreshToken: target.acct.auth.RefreshToken,
				Expiry:       exp.UnixMilli(),
			}
			googleState.Unlock()
		}
	}
	if live != "" {
		if err := writePrivate(agyBackupPath(), []byte(live)); err != nil {
			return fmt.Errorf("magpie couldn't keep a copy of agy's sign-in first; nothing was changed (%v)", err)
		}
	}
	putBack := func() {
		if live == "" {
			return
		}
		if err := kr.Write(live); err != nil {
			log.Printf("agy: putting back the sign-in agy had: %v (a copy is in %s)", err, agyBackupPath())
		}
	}
	if err := kr.Write(fresh); err != nil {
		putBack()
		return fmt.Errorf("%s didn't take %s's sign-in: %w", kr.Where(), target.User, err)
	}
	back, err := kr.Read()
	got, perr := agyParse(back)
	if err != nil || perr != nil || !strings.EqualFold(got.Email, want.Email) || got.refreshToken() != want.refreshToken() {
		putBack()
		return fmt.Errorf("%s didn't keep %s's sign-in; agy is left on the account it had", kr.Where(), target.User)
	}
	if err := switchSideLogin("antigravity", target.User, ls); err != nil {
		putBack()
		return err
	}
	_ = writePrivate(agySwitchedPath(), []byte(time.Now().UTC().Format(time.RFC3339Nano)))
	log.Printf("agy: signed in to %s (was %s)", want.Email, firstNonEmpty(old.Email, "no one"))
	return nil
}
