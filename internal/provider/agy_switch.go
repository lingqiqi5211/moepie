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
	"slices"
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
// sign-in into agy's keyring (service "gemini"), which agy CLI (including
// Orca's native agy chat sessions) and the Antigravity desktop app read at
// start. An account's sign-in on Antigravity's own OAuth client, when it
// has one (from before, or with the temporary AgyLegacySignIn choice), goes
// in the entry from before 1.5.30 (user "antigravity"), which every agy
// reads; an account signed in on agy's unified client alone leaves that
// entry as it is. Its unified sign-in (agy_unified.go) goes in the unified
// entry with the flag that has agy 1.5.30+ and the app read it. Without
// one, the flag is taken away where the app isn't installed, and left
// (newer agy and the app staying on the account they had,
// AgyUnifiedMissing) where it is or may be.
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
//  1. read the live keyring value (an unreadable keyring is unknown, refused),
//     and keep it with its magpie account when it is a unified sign-in;
//  2. if agy already reads this account (its own unified sign-in to it, or
//     this exact refresh token with no unified sign-in to put in place),
//     write nothing and only update logins.json's order;
//  3. renew the picked account's access token(s) first (antigravityApp for
//     legacy, local `agy` CLI for unified when installed);
//  4. back up what agy reads now to 0600 agy-keyring-backup.json, and another
//     sign-in the write would replace in the other entry to
//     agy-keyring-backup-other.json;
//  5. write the entries and the flag and read them back to verify
//     id_token_email and refresh_token, putting back what was there on
//     mismatch or logins.json update failure;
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
var agyGuardEvery = 30 * time.Second

// agyGuardBackoff pauses secret reads in the guard after a denied, cancelled,
// timed-out or locked keyring access so macOS/Linux never enter a prompt storm.
var agyGuardBackoff = keychainDeniedTTL

// agyProcKind is "agy" for the agy CLI, "app" for the Antigravity app's
// main process, "" for anything else: its helpers (--type=…), the
// background updater (--bg-updater) and the language server it ships.
func agyProcKind(args string) string {
	lowAll := strings.ToLower(strings.ReplaceAll(args, `\`, "/"))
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
		if agyIsBgUpdater(rest) {
			return ""
		}
		return "agy"
	}
	if strings.Contains(args, "--type=") {
		return ""
	}
	// macOS bundle paths may contain spaces before Antigravity.app (e.g.
	// "/Users/Foo Bar/Applications/Antigravity.app/Contents/MacOS/Antigravity").
	// Match only when the bundle path is the executable itself (no " /"
	// argument separator before it) and not a nested Electron Helper bundle
	// under Contents/Frameworks/.
	if idx := strings.Index(lowAll, "/antigravity.app/contents/macos/"); idx >= 0 &&
		!strings.Contains(lowAll[:idx], " /") &&
		!strings.Contains(lowAll, "/frameworks/") {
		return "app"
	}
	// Windows: %LOCALAPPDATA%\Programs\antigravity\Antigravity.exe;
	// Linux: …/antigravity/antigravity
	if base == "antigravity.exe" && strings.Contains(low, "/antigravity/") ||
		base == "antigravity" && strings.Contains(low, "/antigravity/") {
		return "app"
	}
	return ""
}

// agyIsBgUpdater reports whether rest carries agy's --bg-updater flag, which
// only fetches/installs updates and never reads or writes agy's keyring entry.
func agyIsBgUpdater(rest string) bool {
	for f := range strings.FieldsSeq(rest) {
		if f == "--bg-updater" || strings.HasPrefix(f, "--bg-updater=") {
			return true
		}
	}
	return false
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
	// IDToken names the account when id_token_email is absent: native agy
	// and the Antigravity desktop app often keep auth_method, id_token and
	// token only (#8372).
	IDToken string `json:"id_token"`
}

func agyParse(raw string) (agyStored, error) {
	var s agyStored
	if err := json.Unmarshal([]byte(raw), &s); err != nil || s.Token == nil {
		return agyStored{}, errors.New("not a sign-in agy stores")
	}
	if s.Email == "" {
		s.Email = claimString(jwtClaims(s.IDToken), "email")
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

// agyRenew renews a sign-in's access token: through Antigravity's own OAuth
// client for a pre-1.5.30 sign-in, and through the local `agy` CLI
// (agyRefreshUnified) for a unified sign-in. Google turning the refresh
// token away means the account is signed out; if `agy` is not installed or
// Google can't be reached, a unified sign-in is returned as-is (agy and the
// desktop app renew it on start), and a legacy one while its access token
// still has >5m left.
func agyRenew(ctx context.Context, raw string) (string, error) {
	var m map[string]any
	if err := json.Unmarshal([]byte(raw), &m); err != nil {
		return "", errors.New("its sign-in can't be read")
	}
	s, err := agyParse(raw)
	if err != nil || s.refreshToken() == "" {
		return "", errors.New("its sign-in can't be renewed: sign in to it again")
	}
	if agyUnified(raw) {
		refreshed, err := agyRefreshUnified(ctx, raw)
		var refused *tokenRefused
		switch {
		case err == nil:
			if fresh, perr := agyParse(refreshed); perr == nil && fresh.Email != "" && s.Email != "" && !strings.EqualFold(fresh.Email, s.Email) {
				return "", fmt.Errorf("Google renewed it as %s's, not %s's", fresh.Email, s.Email)
			}
			return refreshed, nil
		case errors.As(err, &refused) && refused.status >= 400 && refused.status < 500:
			return "", fmt.Errorf("Google no longer takes its sign-in (%s): sign in to it again", refused.msg)
		default:
			return raw, nil
		}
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
		IDToken     string `json:"id_token"`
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
	if who := claimString(jwtClaims(fresh.IDToken), "email"); who != "" && s.Email != "" && !strings.EqualFold(who, s.Email) {
		return "", fmt.Errorf("Google renewed it as %s's, not %s's", who, s.Email)
	}
	tok, _ := m["token"].(map[string]any)
	tok["access_token"] = fresh.AccessToken
	if fresh.TokenType != "" {
		tok["token_type"] = fresh.TokenType
	} else if _, ok := tok["token_type"]; !ok {
		tok["token_type"] = "Bearer"
	}
	if fresh.ExpiresIn > 0 {
		exp := time.Now().Add(time.Duration(fresh.ExpiresIn) * time.Second)
		tok["expires_in"] = fresh.ExpiresIn
		tok["expiry"] = exp.UTC().Format(time.RFC3339Nano)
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

// agyBackupOtherPath keeps the sign-in the last switch that replaced one
// agy wasn't reading wrote over: with agy on its unified sign-in, what its
// entry from before 1.5.30 held.
func agyBackupOtherPath() string {
	return filepath.Join(settings.Dir(), "agy-keyring-backup-other.json")
}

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
// agySwitchMu serializes keyring switches so manual switches and background
// auto-switches never interleave backup/write/verify/guard updates.
var agySwitchMu sync.Mutex

// agyGuardSnapshot carries an active guard's state across a live switch so
// pausing the old guard before writing the keyring never loses previously
// replaced refresh tokens or watched processes.
type agyGuardSnapshot struct {
	active      bool
	kr          agyKeyring
	targetUser  string
	target      agyTarget
	watchApp    bool
	watchPIDs   map[int]bool
	replacedRTs map[string]bool
}

// pauseAgyGuard stops any running guard goroutine before a keyring write so it
// cannot race with our own switch (misinterpreting the new account as an
// outside login or overwriting it mid-switch), returning the prior state.
func pauseAgyGuard() agyGuardSnapshot {
	agyGuardState.Lock()
	snap := agyGuardSnapshot{
		active:      agyGuardState.active,
		kr:          agyGuardState.kr,
		targetUser:  agyGuardState.targetUser,
		target:      agyGuardState.target,
		watchApp:    agyGuardState.watchApp,
		watchPIDs:   maps.Clone(agyGuardState.watchPIDs),
		replacedRTs: maps.Clone(agyGuardState.replacedRTs),
	}
	cancel, done := agyGuardState.cancel, agyGuardState.done
	clearAgyGuardLocked()
	agyGuardState.Unlock()
	if cancel != nil {
		cancel()
	}
	if done != nil {
		<-done
	}
	return snap
}

func resumeAgyGuard(snap agyGuardSnapshot) {
	if !snap.active || snap.kr == nil {
		return
	}
	initialStamp, hasStamp := agyStampOf(snap.kr)
	startAgyGuard(snap.kr, snap.targetUser, snap.target, nil, initialStamp, hasStamp, AgyRunning{}, snap)
}

// agyStampOf is kr's change stamp now, when it gives one.
func agyStampOf(kr agyKeyring) (string, bool) {
	st, ok := kr.(agyKeyringStatter)
	if !ok {
		return "", false
	}
	sctx, scancel := context.WithTimeout(context.Background(), keychainWait)
	defer scancel()
	stamp, err := st.Stat(sctx)
	return stamp, err == nil
}

var agyGuardState struct {
	sync.Mutex
	active      bool
	kr          agyKeyring
	targetUser  string
	target      agyTarget
	watchApp    bool
	watchPIDs   map[int]bool
	replacedRTs map[string]bool
	cancel      context.CancelFunc
	done        chan struct{}
}

// clearAgyGuardLocked empties the guard's state; its lock is held.
func clearAgyGuardLocked() {
	agyGuardState.active = false
	agyGuardState.kr = nil
	agyGuardState.targetUser, agyGuardState.target = "", agyTarget{}
	agyGuardState.watchApp = false
	agyGuardState.watchPIDs = nil
	agyGuardState.replacedRTs = nil
	agyGuardState.cancel, agyGuardState.done = nil, nil
}

func agyGuardActive() bool {
	agyGuardState.Lock()
	defer agyGuardState.Unlock()
	return agyGuardState.active
}

func stopAgyGuard() {
	_ = pauseAgyGuard()
}

func stopAgyGuardIfUser(user string) {
	agyGuardState.Lock()
	match := agyGuardState.active && strings.EqualFold(agyGuardState.targetUser, user)
	agyGuardState.Unlock()
	if match {
		stopAgyGuard()
	}
}

// startAgyGuard holds kr to target, user's, against the sign-ins oldRTs
// (and those a guard still running held it against) written back while
// the processes running watches run.
func startAgyGuard(kr agyKeyring, targetUser string, target agyTarget, oldRTs []string, initialStamp string, hasStamp bool, running AgyRunning, prev agyGuardSnapshot) {
	agyGuardState.Lock()
	oldCancel, oldDone := agyGuardState.cancel, agyGuardState.done
	watchApp := running.App
	watchPIDs := map[int]bool{}
	replacedRTs := map[string]bool{}
	if prev.active {
		watchApp = watchApp || prev.watchApp
		maps.Copy(watchPIDs, prev.watchPIDs)
		maps.Copy(replacedRTs, prev.replacedRTs)
	}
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
	for _, rt := range oldRTs {
		if rt != "" {
			replacedRTs[rt] = true
		}
	}
	for rt := range target.rts() {
		delete(replacedRTs, rt)
	}
	if (!watchApp && len(watchPIDs) == 0) || len(replacedRTs) == 0 {
		clearAgyGuardLocked()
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
	agyGuardState.kr = kr
	agyGuardState.targetUser = targetUser
	agyGuardState.target = target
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
	backoff := agyGuardBackoff
	agyGuardState.Unlock()

	if oldCancel != nil {
		oldCancel()
	}
	if oldDone != nil {
		<-oldDone
	}

	go runAgyGuard(ctx, done, kr, targetUser, target, initialStamp, hasStamp, wApp, wPIDs, rRTs, interval, backoff)
}

// agyKeyringShouldBackoff reports whether err looks like a denied, cancelled,
// timed-out or locked keyring prompt so the guard backs off instead of
// re-prompting every tick.
func agyKeyringShouldBackoff(err error) bool {
	if err == nil || errors.Is(err, context.Canceled) {
		return false
	}
	if errors.Is(err, errKeychainRefused) || errors.Is(err, errKeychainNoAnswer) {
		return true
	}
	low := strings.ToLower(err.Error())
	for _, s := range []string{
		"denied", "cancel", "locked", "dismiss", "disallows interaction",
		"didn't answer in time", "earlier unlock prompt",
	} {
		if strings.Contains(low, s) {
			return true
		}
	}
	return false
}

func runAgyGuard(ctx context.Context, done chan struct{}, kr agyKeyring, targetUser string, target agyTarget, initialStamp string, hasStamp, watchApp bool, watchPIDs map[int]bool, replacedRTs map[string]bool, interval, backoff time.Duration) {
	defer close(done)
	if interval <= 0 {
		interval = 30 * time.Second
	}
	clearIfMine := func() {
		agyGuardState.Lock()
		if agyGuardState.done == done {
			clearAgyGuardLocked()
		}
		agyGuardState.Unlock()
	}
	statter, canStat := kr.(agyKeyringStatter)
	lastStamp, haveStamp := initialStamp, hasStamp
	var backoffUntil time.Time
	refreshStamp := func() {
		if !canStat {
			return
		}
		sctx, scancel := context.WithTimeout(ctx, keychainWait)
		stamp, serr := statter.Stat(sctx)
		scancel()
		if serr == nil {
			lastStamp, haveStamp = stamp, true
		}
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
		if ctx.Err() != nil {
			return
		}
		var observedStamp string
		var observedOK bool
		if canStat {
			sctx, scancel := context.WithTimeout(ctx, keychainWait)
			stamp, serr := statter.Stat(sctx)
			scancel()
			if ctx.Err() != nil {
				return
			}
			if serr == nil {
				if haveStamp && stamp == lastStamp {
					// Keyring item unchanged since our last verified write/read:
					// skip reading the secret so macOS never prompts for ACL.
					continue
				}
				observedStamp, observedOK = stamp, true
			} else if errors.Is(serr, errAgyNoEntry) {
				continue
			}
		}
		if !backoffUntil.IsZero() && time.Now().Before(backoffUntil) {
			continue
		}
		rctx, rcancel := context.WithTimeout(ctx, agyKeyWait)
		found, cur, err := target.look(rctx, kr, replacedRTs)
		rcancel()
		if ctx.Err() != nil {
			return
		}
		if err != nil {
			if agyKeyringShouldBackoff(err) && backoff > 0 {
				backoffUntil = time.Now().Add(backoff)
				log.Printf("agy: keyring guard pausing %s after access error: %v", backoff, err)
			}
			continue
		}
		backoffUntil = time.Time{}
		switch found {
		case agyLookHeld:
			if observedOK {
				lastStamp, haveStamp = observedStamp, true
			} else {
				refreshStamp()
			}
			continue
		case agyLookOutside:
			// the user's own sign-in is on the timeline before the guard
			// says it stopped, so whoever waits on that reads it there
			if cur.Email != "" {
				NoteAgyActive(targetUser, cur.Email, time.Now().UTC())
			}
			clearIfMine()
			log.Printf("agy: keyring changed to %s outside magpie; stopping keyring guard", firstNonEmpty(cur.Email, "another account"))
			return
		}
		// An older process overwrote the keyring back to a replaced account:
		// restore all the target, both entries and the flag as the switch left them.
		renewEntry := func(raw string) string {
			s, err := agyParse(raw)
			if err != nil {
				return raw
			}
			if exp := s.expiry(); !exp.IsZero() && time.Until(exp) > 5*time.Minute {
				return raw
			}
			rctx, rcancel := context.WithTimeout(ViaLogin(ctx, "antigravity", targetUser), 20*time.Second)
			defer rcancel()
			if fresh, rerr := agyRenew(rctx, raw); rerr == nil {
				return fresh
			}
			return raw
		}
		target.legacy = renewEntry(target.legacy)
		target.unified = renewEntry(target.unified)
		wctx, wcancel := context.WithTimeout(ctx, agyKeyWait)
		err = target.apply(wctx, kr)
		wcancel()
		if ctx.Err() != nil {
			return
		}
		if err != nil {
			if agyKeyringShouldBackoff(err) && backoff > 0 {
				backoffUntil = time.Now().Add(backoff)
			}
			log.Printf("agy: keyring guard failed to restore %s: %v", targetUser, err)
			continue
		}
		refreshStamp()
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

// agyOnAlready makes user, whom agy is signed in to already with old (live,
// as stored), magpie's pick, and writes nothing to the keyring. A guard
// still holding agy to another account, whose older process put this one
// back, holds it to this one from now on.
func agyOnAlready(kr agyKeyring, user, live string, old agyStored, ls []sideLogin) error {
	if err := switchSideLogin("antigravity", user, ls); err != nil {
		return err
	}
	prev := pauseAgyGuard()
	if prev.active && !prev.target.rts()[old.refreshToken()] {
		// what agy reads is held: its unified entry with the flag, or the
		// entry from before
		target := agyTarget{legacy: live}
		if _, ok := kr.(agySlots); ok && agyUnified(live) {
			target = agyTarget{unified: live, flag: agyFlagOn}
		}
		lc, cancel := context.WithTimeout(context.Background(), 5*time.Second)
		running, _ := agyRunningNow(lc)
		cancel()
		startAgyGuard(kr, user, target, slices.Collect(maps.Keys(prev.target.rts())), "", false, running, prev)
		NoteAgyActive(prev.targetUser, user, time.Now())
	} else {
		resumeAgyGuard(prev)
		NoteAgyActive("", user, time.Now())
	}
	return nil
}

// switchAntigravityAgyKeyring signs agy (and the Antigravity desktop app)
// in to user, one of magpie's built-in Antigravity accounts. Running agy
// processes are allowed to continue undisturbed on their old account while
// new sessions pick up user immediately; the anti-overwrite guard protects
// the keyring until those older processes exit.
func switchAntigravityAgyKeyring(user string) error {
	agySwitchMu.Lock()
	defer agySwitchMu.Unlock()
	noteAgyUnifiedMissing("", false)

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
	readCtx, readCancel := context.WithTimeout(context.Background(), keychainAsk)
	live, err := kr.Read(readCtx)
	readCancel()
	switch {
	case errors.Is(err, errAgyNoEntry):
		live = ""
	case err != nil:
		return fmt.Errorf("magpie couldn't read agy's sign-in in %s, so it doesn't know who agy is signed in to; nothing was changed (%v)", kr.Where(), err)
	}
	_, slotted := kr.(agySlots)
	var old agyStored
	if live != "" {
		if old, err = agyParse(live); err != nil {
			return fmt.Errorf("agy's sign-in in %s isn't one magpie can read; nothing was changed", kr.Where())
		}
		// a unified sign-in agy or the app made is kept with its account,
		// to be put back when agy is switched to it again
		keepAgyUnified(live)
	}
	// an account signed in on agy's unified client alone (the temporary
	// legacy choice off) has no sign-in for the entry from before: that
	// entry is left as it is, never emptied
	legacy := target.acct.auth.Client != agyClientUnified
	uni := ""
	if slotted || !legacy {
		uni = agyUnifiedSaved(target.User)
	}
	if uni == "" && !legacy {
		if uni, err = agyUnifiedPayload(target.User, target.Plan, target.acct.auth); err != nil {
			return fmt.Errorf("%s: %w", target.User, err)
		}
	}
	if live != "" {
		// its own unified sign-in to this account stays; its sign-in from
		// before stays too unless there is a unified one to put beside it
		if rt := old.refreshToken(); strings.EqualFold(old.Email, target.User) && rt != "" && (agyUnified(live) || legacy && rt == target.acct.auth.RefreshToken && uni == "") {
			return agyOnAlready(kr, target.User, live, old, ls)
		}
	}
	// Snapshot running agy / Antigravity processes so the anti-overwrite guard
	// knows which older processes may refresh and write back the old account.
	lc, lcancel := context.WithTimeout(context.Background(), 5*time.Second)
	running, _ := agyRunningNow(lc)
	lcancel()

	ctx, cancel := context.WithTimeout(ViaLogin(context.Background(), "antigravity", target.User), 30*time.Second)
	defer cancel()
	fresh := ""
	if legacy {
		raw, err := agyPayloadFor(target.acct)
		if err != nil {
			return fmt.Errorf("%s: %w", target.User, err)
		}
		if fresh, err = agyRenew(ctx, raw); err != nil {
			return fmt.Errorf("%s: %w", target.User, err)
		}
	}
	if uni != "" {
		// the unified sign-in renewed through agy's unified client; one
		// Google won't renew any more is left out where the account has one
		// from before to switch to
		renewed, err := agyRenew(ctx, uni)
		switch {
		case err == nil:
			uni = renewed
		case legacy:
			log.Printf("agy: %s's unified sign-in: %v; switching agy's older entry alone", target.User, err)
			uni = ""
		default:
			return fmt.Errorf("%s: %w", target.User, err)
		}
	}
	want, _ := agyParse(firstNonEmpty(fresh, uni))
	if want.Email == "" {
		want.Email = target.User
	}
	if acc := want.accessToken(); acc != "" && want.refreshToken() == target.acct.auth.RefreshToken {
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
	// what goes where: the sign-in from before, for agy 1.5.29 and earlier,
	// when the account has one; the unified one with its flag when magpie
	// keeps one; else the flag taken away only where the app, which reads
	// unified sign-ins alone, isn't installed
	t := agyTarget{legacy: fresh}
	missing := false
	switch {
	case !slotted:
		t.legacy = firstNonEmpty(fresh, uni) // the one entry there is
	case uni != "":
		t.unified, t.flag = uni, agyFlagOn
	case agyDesktopNotThere():
		t.flag = agyFlagOff
	default:
		missing = true
	}
	hctx, hcancel := context.WithTimeout(context.Background(), keychainAsk)
	held, err := agyHold(hctx, kr, live, t)
	hcancel()
	if err != nil {
		return fmt.Errorf("magpie couldn't read the sign-in in %s it would write over; nothing was changed (%v)", kr.Where(), err)
	}
	for _, b := range []struct{ path, value string }{{agyBackupPath(), held.live}, {agyBackupOtherPath(), held.other()}} {
		if b.value == "" {
			continue
		}
		if err := writePrivate(b.path, []byte(b.value)); err != nil {
			return fmt.Errorf("magpie couldn't keep a copy of agy's sign-in first; nothing was changed (%v)", err)
		}
	}
	prevGuard := pauseAgyGuard()
	putBack := func() {
		pctx, pcancel := context.WithTimeout(context.Background(), keychainAsk)
		err := held.putBack(pctx, kr, t)
		pcancel()
		if err != nil {
			log.Printf("agy: putting back the sign-in agy had: %v (a copy is in %s)", err, agyBackupPath())
		}
		resumeAgyGuard(prevGuard)
	}
	wctx, wcancel := context.WithTimeout(context.Background(), keychainAsk)
	err = t.apply(wctx, kr)
	wcancel()
	if err != nil {
		putBack()
		return fmt.Errorf("%s didn't take %s's sign-in: %w", kr.Where(), target.User, err)
	}
	vctx, vcancel := context.WithTimeout(context.Background(), keychainAsk)
	err = t.holds(vctx, kr)
	vcancel()
	if err != nil {
		putBack()
		return fmt.Errorf("%s didn't keep %s's sign-in; agy is left on the account it had", kr.Where(), target.User)
	}
	if err := switchSideLogin("antigravity", target.User, ls); err != nil {
		putBack()
		return err
	}
	if t.unified != "" {
		// kept as renewed, for the next switch to start from
		if _, _, err := setAgyUnified(t.unified); err != nil {
			log.Printf("agy: couldn't keep %s's renewed unified sign-in: %v", target.User, err)
		}
	}
	switchedAt := time.Now().UTC()
	_ = writePrivate(agySwitchedPath(), []byte(switchedAt.Format(time.RFC3339Nano)))
	NoteAgyActive(old.Email, want.Email, switchedAt)
	if missing {
		// newer agy reads the entry written too when the flag is gone or
		// the unified entry was empty (agy read the older one then); the
		// app stays on its own either way. Nothing more is read for it.
		newAgy := held.uni && live != "" && live != held.legacy
		noteAgyUnifiedMissing(target.User, newAgy)
		stay := "the Antigravity app stays"
		if newAgy {
			stay = "newer agy and the Antigravity app stay"
		}
		log.Printf("agy: %s has no unified sign-in in magpie: agy 1.5.29 and earlier use it; %s on the account they had until it is signed in once in agy or the app", target.User, stay)
	}
	// the sign-ins written over, in either entry, and the one agy read when
	// it reads another now: an older process on one writes it back when it
	// renews. With the unified entry and the flag left, the sign-in there
	// isn't written over.
	mine := t.rts()
	over := []string{held.legacy, held.unified}
	if !missing || live == held.legacy {
		over = append(over, live)
	}
	var replaced []string
	for _, v := range over {
		if p, err := agyParse(v); err == nil && p.refreshToken() != "" && !mine[p.refreshToken()] {
			replaced = append(replaced, p.refreshToken())
		}
	}
	if (len(replaced) > 0 && !running.none()) || (prevGuard.active && (prevGuard.watchApp || len(prevGuard.watchPIDs) > 0)) {
		initialStamp, hasStamp := agyStampOf(kr)
		startAgyGuard(kr, want.Email, t, replaced, initialStamp, hasStamp, running, prevGuard)
		log.Printf("agy: signed in to %s (was %s; guarding keyring while %s runs)", want.Email, firstNonEmpty(old.Email, "no one"), firstNonEmpty(strings.Join(running.names(), ", "), "older processes"))
	} else {
		stopAgyGuard()
		log.Printf("agy: signed in to %s (was %s)", want.Email, firstNonEmpty(old.Email, "no one"))
	}
	return nil
}
