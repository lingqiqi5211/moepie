package provider

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"log"
	"maps"
	"net/url"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"time"

	"github.com/yetone/magpie/internal/proc"
	"github.com/yetone/magpie/internal/settings"
)

// Switching agy's own account (#1908) for the built-in Antigravity provider:
// when an Antigravity account is in switch-only mode (Provider.SwitchOnly or
// per-account AccountModeSwitch), or when switched explicitly from the Agents
// row's agy account picker (SwitchAgyLogin), picking it writes its Google
// sign-in into agy's keyring entry (service "gemini", user "antigravity"),
// which both agy CLI (including Orca's native agy chat sessions) and the
// Antigravity 2.x desktop app read at start.
//
// Switching is allowed while older agy CLI / Antigravity sessions are still
// running: already-open sessions keep their old account in memory until they
// exit, and newly opened sessions pick up the new account immediately.
// Because an older running process may write its old account back to the
// keyring when renewing its token (~55 min), a lightweight anti-overwrite
// guard watches only the pre-switch PIDs and restores the target account if
// one of the replaced refresh tokens is written back. Once all pre-switch
// processes exit (or the user manually signs in to a third account outside
// magpie), the guard stops automatically.
//
// Step by step, refused at the first failure:
//  1. read the live keyring value (an unreadable keyring is unknown, refused);
//  2. if agy already holds this exact account and refresh token, only update
//     logins.json's order;
//  3. renew the picked account's access token with Google first using
//     antigravityApp's OAuth client (the same client agy uses);
//  4. back up what the keyring currently holds to 0600 agy-keyring-backup.json;
//  5. write the keyring in place and read it back to verify id_token_email and
//     refresh_token, rolling back to the backup on mismatch or logins.json
//     update failure;
//  6. if older agy / Antigravity processes were running at switch time, start
//     (or update) the anti-overwrite keyring guard until they exit.

// agyFamily and agyEnvOf are how agy's processes are listed and told apart;
// a test stands in for them.
var (
	agyFamily = proc.Family
	agyEnvOf  = proc.EnvOf
)

// agyGuardEvery is how often the anti-overwrite guard checks the keyring
// while pre-switch agy / Antigravity processes are still running.
var agyGuardEvery = 10 * time.Second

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
// app, and agy CLIs by pid.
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

// AgyUnlistedError is returned if agy processes couldn't be listed.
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

// agyGuardState tracks pre-switch agy / Antigravity processes so that if an
// older running process refreshes its old token (~55 min) and overwrites the
// shared OS keyring back to a replaced account, magpie restores the target
// account automatically. The guard exits as soon as all watched processes
// have ended or the user manually signs in to a third account outside magpie.
var agyGuardState struct {
	sync.Mutex
	active      bool
	targetUser  string
	targetRT    string
	targetRaw   string
	watchApp    bool
	watchPIDs   map[int]bool
	replacedRTs map[string]bool
	cancel      context.CancelFunc
	done        chan struct{}
}

func agyGuardActive() bool {
	agyGuardState.Lock()
	defer agyGuardState.Unlock()
	return agyGuardState.active
}

func stopAgyGuard() {
	agyGuardState.Lock()
	cancel, done := agyGuardState.cancel, agyGuardState.done
	agyGuardState.active = false
	agyGuardState.targetUser, agyGuardState.targetRT, agyGuardState.targetRaw = "", "", ""
	agyGuardState.watchApp = false
	agyGuardState.watchPIDs = nil
	agyGuardState.replacedRTs = nil
	agyGuardState.cancel, agyGuardState.done = nil, nil
	agyGuardState.Unlock()
	if cancel != nil {
		cancel()
	}
	if done != nil {
		<-done
	}
}

func stopAgyGuardIfUser(user string) {
	agyGuardState.Lock()
	match := agyGuardState.active && strings.EqualFold(agyGuardState.targetUser, user)
	agyGuardState.Unlock()
	if match {
		stopAgyGuard()
	}
}

func startAgyGuard(kr agyKeyring, targetUser, targetRT, targetRaw, oldRT string, running AgyRunning) {
	agyGuardState.Lock()
	oldCancel, oldDone := agyGuardState.cancel, agyGuardState.done
	watchApp := running.App
	watchPIDs := map[int]bool{}
	replacedRTs := map[string]bool{}
	if agyGuardState.active {
		watchApp = watchApp || agyGuardState.watchApp
		maps.Copy(watchPIDs, agyGuardState.watchPIDs)
		maps.Copy(replacedRTs, agyGuardState.replacedRTs)
	}
	for _, pid := range running.PIDs {
		watchPIDs[pid] = true
	}
	for _, pid := range running.Plugin {
		watchPIDs[pid] = true
	}
	if oldRT != "" {
		replacedRTs[oldRT] = true
	}
	delete(replacedRTs, targetRT)
	if (!watchApp && len(watchPIDs) == 0) || len(replacedRTs) == 0 {
		agyGuardState.active = false
		agyGuardState.cancel, agyGuardState.done = nil, nil
		agyGuardState.Unlock()
		if oldCancel != nil {
			oldCancel()
		}
		if oldDone != nil {
			<-oldDone
		}
		return
	}
	ctx, cancel := context.WithCancel(context.Background())
	done := make(chan struct{})
	agyGuardState.active = true
	agyGuardState.targetUser = targetUser
	agyGuardState.targetRT = targetRT
	agyGuardState.targetRaw = targetRaw
	agyGuardState.watchApp = watchApp
	agyGuardState.watchPIDs = watchPIDs
	agyGuardState.replacedRTs = replacedRTs
	agyGuardState.cancel = cancel
	agyGuardState.done = done
	// Snapshot copies for the goroutine so it never races with a later update.
	wApp := watchApp
	wPIDs := maps.Clone(watchPIDs)
	rRTs := maps.Clone(replacedRTs)
	interval := agyGuardEvery
	agyGuardState.Unlock()

	if oldCancel != nil {
		oldCancel()
	}
	if oldDone != nil {
		<-oldDone
	}

	go runAgyGuard(ctx, done, kr, targetUser, targetRT, targetRaw, wApp, wPIDs, rRTs, interval)
}

func runAgyGuard(ctx context.Context, done chan struct{}, kr agyKeyring, targetUser, targetRT, targetRaw string, watchApp bool, watchPIDs map[int]bool, replacedRTs map[string]bool, interval time.Duration) {
	defer close(done)
	if interval <= 0 {
		interval = 10 * time.Second
	}
	clearIfMine := func() {
		agyGuardState.Lock()
		if agyGuardState.done == done {
			agyGuardState.active = false
			agyGuardState.targetUser, agyGuardState.targetRT, agyGuardState.targetRaw = "", "", ""
			agyGuardState.watchApp = false
			agyGuardState.watchPIDs = nil
			agyGuardState.replacedRTs = nil
			agyGuardState.cancel, agyGuardState.done = nil, nil
		}
		agyGuardState.Unlock()
	}
	t := time.NewTicker(interval)
	defer t.Stop()
	for {
		select {
		case <-ctx.Done():
			return
		case <-t.C:
		}
		if !agyWatchedAlive(ctx, watchApp, watchPIDs) {
			clearIfMine()
			log.Printf("agy: older processes exited; stopping keyring guard for %s", targetUser)
			return
		}
		live, err := kr.Read()
		if err != nil {
			continue
		}
		cur, err := agyParse(live)
		if err != nil {
			continue
		}
		curRT := cur.refreshToken()
		if curRT == targetRT {
			continue
		}
		if !replacedRTs[curRT] {
			clearIfMine()
			log.Printf("agy: keyring changed to %s outside magpie; stopping keyring guard", firstNonEmpty(cur.Email, "another account"))
			return
		}
		// An older process overwrote the keyring back to a replaced account: restore target.
		toWrite := targetRaw
		if s, err := agyParse(targetRaw); err == nil {
			if exp := s.expiry(); exp.IsZero() || time.Until(exp) <= 5*time.Minute {
				rctx, rcancel := context.WithTimeout(ViaLogin(ctx, "antigravity", targetUser), 20*time.Second)
				if fresh, rerr := agyRenew(rctx, targetRaw); rerr == nil {
					toWrite = fresh
					targetRaw = fresh
				}
				rcancel()
			}
		}
		if err := kr.Write(toWrite); err != nil {
			log.Printf("agy: keyring guard failed to restore %s: %v", targetUser, err)
			continue
		}
		log.Printf("agy: restored %s in keyring after older process wrote back %s", targetUser, firstNonEmpty(cur.Email, "previous account"))
	}
}

func agyWatchedAlive(ctx context.Context, watchApp bool, watchPIDs map[int]bool) bool {
	c, cancel := context.WithTimeout(ctx, 5*time.Second)
	defer cancel()
	r, err := agyRunningNow(c)
	if err != nil {
		// Unlistable transiently: assume still alive so we don't drop the guard prematurely.
		return true
	}
	if watchApp && r.App {
		return true
	}
	for _, pid := range r.PIDs {
		if watchPIDs[pid] {
			return true
		}
	}
	for _, pid := range r.Plugin {
		if watchPIDs[pid] {
			return true
		}
	}
	return false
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
// in to user, one of magpie's built-in Antigravity accounts. Running agy
// processes are allowed to continue undisturbed on their old account while
// new sessions pick up user immediately; the anti-overwrite guard protects
// the keyring until those older processes exit.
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
	// Snapshot running agy / Antigravity processes so the anti-overwrite guard
	// knows which older processes may refresh and write back the old account.
	lc, lcancel := context.WithTimeout(context.Background(), 5*time.Second)
	running, _ := agyRunningNow(lc)
	lcancel()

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
	if old.refreshToken() != "" && old.refreshToken() != want.refreshToken() && !running.none() {
		startAgyGuard(kr, want.Email, want.refreshToken(), fresh, old.refreshToken(), running)
		log.Printf("agy: signed in to %s (was %s; guarding keyring while %s runs)", want.Email, firstNonEmpty(old.Email, "no one"), strings.Join(running.names(), ", "))
	} else {
		stopAgyGuard()
		log.Printf("agy: signed in to %s (was %s)", want.Email, firstNonEmpty(old.Email, "no one"))
	}
	return nil
}
