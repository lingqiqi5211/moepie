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
// Antigravity 2.x desktop app read at start. magpie's own sign-ins are
// Antigravity's OAuth client's, so they go there, and the flag that has
// agy 1.5.30+ read its unified entry is taken away (agySlots); the unified
// entry itself is left as it is.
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
//  2. if agy already holds this exact account and refresh token, or its own
//     unified sign-in to this account, write nothing and only update
//     logins.json's order;
//  3. renew the picked account's access token with Google first using
//     antigravityApp's OAuth client (the same client agy uses);
//  4. back up what agy reads now to 0600 agy-keyring-backup.json, and another
//     sign-in the write would replace in the other entry to
//     agy-keyring-backup-other.json;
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

// agyRenew has Google renew a sign-in's access token with its own
// refresh token, through Antigravity's OAuth client: the sign-in with
// the new token in it. Google turning the refresh token away means the
// account is signed out; failing to reach Google, the sign-in is taken
// as it is while its access token has a while to run. A sign-in of agy
// 1.5.30's unified track is taken as it is: it was given to another client
// than Antigravity's, which Google won't renew it through, and agy renews
// it itself.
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
		return raw, nil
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
	targetRT    string
	targetRaw   string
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
		targetRT:    agyGuardState.targetRT,
		targetRaw:   agyGuardState.targetRaw,
		watchApp:    agyGuardState.watchApp,
		watchPIDs:   maps.Clone(agyGuardState.watchPIDs),
		replacedRTs: maps.Clone(agyGuardState.replacedRTs),
	}
	cancel, done := agyGuardState.cancel, agyGuardState.done
	agyGuardState.active = false
	agyGuardState.kr = nil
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
	return snap
}

func resumeAgyGuard(snap agyGuardSnapshot) {
	if !snap.active || snap.kr == nil {
		return
	}
	var initialStamp string
	var hasStamp bool
	if st, ok := snap.kr.(agyKeyringStatter); ok {
		sctx, scancel := context.WithTimeout(context.Background(), keychainWait)
		if stamp, serr := st.Stat(sctx); serr == nil {
			initialStamp, hasStamp = stamp, true
		}
		scancel()
	}
	startAgyGuard(snap.kr, snap.targetUser, snap.targetRT, snap.targetRaw, nil, initialStamp, hasStamp, AgyRunning{}, snap)
}

var agyGuardState struct {
	sync.Mutex
	active      bool
	kr          agyKeyring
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

func startAgyGuard(kr agyKeyring, targetUser, targetRT, targetRaw string, oldRTs []string, initialStamp string, hasStamp bool, running AgyRunning, prev agyGuardSnapshot) {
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
	delete(replacedRTs, targetRT)
	if (!watchApp && len(watchPIDs) == 0) || len(replacedRTs) == 0 {
		agyGuardState.active = false
		agyGuardState.kr = nil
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
	agyGuardState.kr = kr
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
	backoff := agyGuardBackoff
	agyGuardState.Unlock()

	if oldCancel != nil {
		oldCancel()
	}
	if oldDone != nil {
		<-oldDone
	}

	go runAgyGuard(ctx, done, kr, targetUser, targetRT, targetRaw, initialStamp, hasStamp, wApp, wPIDs, rRTs, interval, backoff)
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

func runAgyGuard(ctx context.Context, done chan struct{}, kr agyKeyring, targetUser, targetRT, targetRaw, initialStamp string, hasStamp, watchApp bool, watchPIDs map[int]bool, replacedRTs map[string]bool, interval, backoff time.Duration) {
	defer close(done)
	if interval <= 0 {
		interval = 30 * time.Second
	}
	clearIfMine := func() {
		agyGuardState.Lock()
		if agyGuardState.done == done {
			agyGuardState.active = false
			agyGuardState.kr = nil
			agyGuardState.targetUser, agyGuardState.targetRT, agyGuardState.targetRaw = "", "", ""
			agyGuardState.watchApp = false
			agyGuardState.watchPIDs = nil
			agyGuardState.replacedRTs = nil
			agyGuardState.cancel, agyGuardState.done = nil, nil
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
		live, err := kr.Read(rctx)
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
		cur, err := agyParse(live)
		if err != nil {
			continue
		}
		curRT := cur.refreshToken()
		if curRT == targetRT {
			if observedOK {
				lastStamp, haveStamp = observedStamp, true
			} else {
				refreshStamp()
			}
			continue
		}
		if !replacedRTs[curRT] {
			// the user's own sign-in is on the timeline before the guard
			// says it stopped, so whoever waits on that reads it there
			if cur.Email != "" {
				NoteAgyActive(targetUser, cur.Email, time.Now().UTC())
			}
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
		wctx, wcancel := context.WithTimeout(ctx, agyKeyWait)
		err = kr.Write(wctx, toWrite)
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
	if prev.active && prev.targetRT != old.refreshToken() {
		lc, cancel := context.WithTimeout(context.Background(), 5*time.Second)
		running, _ := agyRunningNow(lc)
		cancel()
		startAgyGuard(kr, user, old.refreshToken(), live, []string{prev.targetRT}, "", false, running, prev)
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
	var old agyStored
	if live != "" {
		if old, err = agyParse(live); err != nil {
			return fmt.Errorf("agy's sign-in in %s isn't one magpie can read; nothing was changed", kr.Where())
		}
		// its own unified sign-in stays: magpie's is another client's, and
		// agy would be put back on the track from before 1.5.30 for nothing
		if rt := old.refreshToken(); strings.EqualFold(old.Email, target.User) && rt != "" && (rt == target.acct.auth.RefreshToken || agyUnified(live)) {
			return agyOnAlready(kr, target.User, live, old, ls)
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
	hctx, hcancel := context.WithTimeout(context.Background(), keychainAsk)
	held, err := agyHold(hctx, kr, live, fresh)
	hcancel()
	if err != nil {
		return fmt.Errorf("magpie couldn't read the sign-in in %s it would write over; nothing was changed (%v)", kr.Where(), err)
	}
	for _, b := range []struct{ path, value string }{{agyBackupPath(), held.live}, {agyBackupOtherPath(), held.over}} {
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
		err := held.putBack(pctx, kr, fresh)
		pcancel()
		if err != nil {
			log.Printf("agy: putting back the sign-in agy had: %v (a copy is in %s)", err, agyBackupPath())
		}
		resumeAgyGuard(prevGuard)
	}
	wctx, wcancel := context.WithTimeout(context.Background(), keychainAsk)
	err = kr.Write(wctx, fresh)
	wcancel()
	if err != nil {
		putBack()
		return fmt.Errorf("%s didn't take %s's sign-in: %w", kr.Where(), target.User, err)
	}
	vctx, vcancel := context.WithTimeout(context.Background(), keychainAsk)
	back, err := kr.Read(vctx)
	vcancel()
	got, perr := agyParse(back)
	if err != nil || perr != nil || !strings.EqualFold(got.Email, want.Email) || got.refreshToken() != want.refreshToken() {
		putBack()
		return fmt.Errorf("%s didn't keep %s's sign-in; agy is left on the account it had", kr.Where(), target.User)
	}
	if err := switchSideLogin("antigravity", target.User, ls); err != nil {
		putBack()
		return err
	}
	switchedAt := time.Now().UTC()
	_ = writePrivate(agySwitchedPath(), []byte(switchedAt.Format(time.RFC3339Nano)))
	NoteAgyActive(old.Email, want.Email, switchedAt)
	// the sign-ins written over: the one agy read, and another one in the
	// entry written (the app's, while agy was on its unified one), which the
	// app running on it would write back when it renews
	var replaced []string
	over, _ := agyParse(held.over)
	for _, rt := range []string{old.refreshToken(), over.refreshToken()} {
		if rt != "" && rt != want.refreshToken() {
			replaced = append(replaced, rt)
		}
	}
	if (len(replaced) > 0 && !running.none()) || (prevGuard.active && (prevGuard.watchApp || len(prevGuard.watchPIDs) > 0)) {
		var initialStamp string
		var hasStamp bool
		if st, ok := kr.(agyKeyringStatter); ok {
			sctx, scancel := context.WithTimeout(context.Background(), keychainWait)
			if stamp, serr := st.Stat(sctx); serr == nil {
				initialStamp, hasStamp = stamp, true
			}
			scancel()
		}
		startAgyGuard(kr, want.Email, want.refreshToken(), fresh, replaced, initialStamp, hasStamp, running, prevGuard)
		log.Printf("agy: signed in to %s (was %s; guarding keyring while %s runs)", want.Email, firstNonEmpty(old.Email, "no one"), firstNonEmpty(strings.Join(running.names(), ", "), "older processes"))
	} else {
		stopAgyGuard()
		log.Printf("agy: signed in to %s (was %s)", want.Email, firstNonEmpty(old.Email, "no one"))
	}
	return nil
}
