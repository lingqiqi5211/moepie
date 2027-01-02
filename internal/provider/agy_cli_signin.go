package provider

// Signing in to Antigravity on agy's unified track, and renewing those
// tokens, by delegating to the locally installed `agy` CLI in an isolated
// temporary home with AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1 (so the user's
// real keyring and agy config are never touched, and magpie carries no
// unified OAuth client secret of its own — just as Claude Code accounts
// sign in through `claude auth login` in claude_signin.go).

import (
	"bufio"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"sync"
	"time"

	"github.com/yetone/magpie/internal/appdir"
	"github.com/yetone/magpie/internal/lazyre"
	"github.com/yetone/magpie/internal/netproxy"
	"github.com/yetone/magpie/internal/proc"
	"github.com/yetone/magpie/internal/settings"
	"github.com/yetone/magpie/internal/wslrun"
)

// errNoAgyCLI is returned when `agy` is not installed on this machine (nor
// in a running WSL distro on Windows).
var errNoAgyCLI = errors.New("agy CLI is not installed")

// agyCLI is the `agy` binary magpie delegates unified sign-in and refresh to.
type agyCLI struct {
	path string
	wsl  *wslrun.Tool
}

// agyExecutable locates `agy` on this computer; a var so tests can stand in
// for it without touching the real binary.
var agyExecutable = defaultAgyExecutable

func defaultAgyExecutable() string {
	if p, err := proc.LookPath("agy"); err == nil && p != "" {
		return p
	}
	if runtime.GOOS == "windows" {
		if local := os.Getenv("LOCALAPPDATA"); local != "" {
			for _, name := range []string{"agy.exe", "agy.EXE"} {
				p := filepath.Join(local, "agy", "bin", name)
				if fi, err := os.Stat(p); err == nil && !fi.IsDir() {
					return p
				}
			}
		}
		return ""
	}
	if home, err := os.UserHomeDir(); err == nil && home != "" {
		for _, p := range []string{
			filepath.Join(home, ".local", "bin", "agy"),
			"/usr/local/bin/agy",
		} {
			if fi, err := os.Stat(p); err == nil && !fi.IsDir() {
				return p
			}
		}
	}
	return ""
}

// findAgyCLI finds `agy` on this computer, or in a running WSL distro on
// Windows. A var so tests can control whether agy is present.
var findAgyCLI = defaultFindAgyCLI

func defaultFindAgyCLI() (agyCLI, bool) {
	if p := agyExecutable(); p != "" {
		return agyCLI{path: p}, true
	}
	if runtime.GOOS == "windows" {
		if t, ok := wslrun.Find("agy"); ok {
			return agyCLI{wsl: &t}, true
		}
	}
	return agyCLI{}, false
}

func (c agyCLI) command(ctx context.Context, args ...string) *exec.Cmd {
	if c.wsl != nil {
		return c.wsl.Command(ctx, args...)
	}
	return proc.CommandContext(ctx, c.path, args...)
}

func (c agyCLI) probe(ctx context.Context, args ...string) *exec.Cmd {
	if c.wsl != nil {
		return c.wsl.Probe(ctx, args...)
	}
	return proc.ProbeContext(ctx, c.path, args...)
}

// agyIsolatedEnv returns env pointed at a temporary home directory with
// file-backed token storage forced, stripping any ambient Google/agy auth
// or gateway overrides so `agy` never reads or writes the user's real
// keyring or live config.
func agyIsolatedEnv(env []string, home string) []string {
	out := make([]string, 0, len(env)+10)
	for _, kv := range env {
		k, _, _ := strings.Cut(kv, "=")
		switch strings.ToUpper(k) {
		case "HOME", "USERPROFILE", "HOMEDRIVE", "HOMEPATH",
			"APPDATA", "LOCALAPPDATA",
			"XDG_CONFIG_HOME", "XDG_CACHE_HOME", "XDG_DATA_HOME",
			"AGY_CLI_FORCE_FILE_TOKEN_STORAGE",
			"GEMINI_API_KEY", "GOOGLE_API_KEY", "AGY_ADC_AUTH",
			"GOOGLE_GENAI_USE_VERTEXAI", "GOOGLE_GEMINI_BASE_URL",
			"AGY_LLM_GATEWAY_URL", "SSH_CONNECTION":
			continue
		}
		out = append(out, kv)
	}
	out = append(out,
		"HOME="+home,
		"USERPROFILE="+home,
		"XDG_CONFIG_HOME="+filepath.Join(home, ".config"),
		"XDG_CACHE_HOME="+filepath.Join(home, ".cache"),
		"XDG_DATA_HOME="+filepath.Join(home, ".local", "share"),
		"AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1",
	)
	if runtime.GOOS == "windows" {
		if vol := filepath.VolumeName(home); vol != "" {
			out = append(out, "HOMEDRIVE="+vol, "HOMEPATH="+strings.TrimPrefix(home, vol))
		}
		out = append(out,
			"APPDATA="+filepath.Join(home, "AppData", "Roaming"),
			"LOCALAPPDATA="+filepath.Join(home, "AppData", "Local"),
		)
	}
	return out
}

func (c agyCLI) env(env []string, home string) []string {
	env = agyIsolatedEnv(env, home)
	if c.wsl == nil {
		return env
	}
	return c.wsl.Env(env, "HOME/p", "XDG_CONFIG_HOME/p", "XDG_CACHE_HOME/p", "XDG_DATA_HOME/p", "AGY_CLI_FORCE_FILE_TOKEN_STORAGE")
}

// agyCLISignIn tracks an `agy login` subprocess started by magpie.
type agyCLISignIn struct {
	mu        sync.Mutex
	in        io.WriteCloser
	port      string // localhost callback port, when agy opened a browser
	noBrowser bool
}

// agyLogins counts `agy login` goroutines still running, so tests can wait
// for subprocesses and temp directories to finish cleanly.
var agyLogins sync.WaitGroup

// agyNoBrowser says `agy login` should run with --no-browser (printing the
// link and taking the pasted code/URL on stdin instead of launching a local
// browser). On Windows and WSL `agy` invokes rundll32 / wslview under the
// isolated temp HOME/LOCALAPPDATA, which spawns a blank browser profile;
// --no-browser lets magpie open the link in the user's real default browser
// (or show it link-only when SignInLinkOnly is set).
func agyNoBrowser() bool {
	return agyNoBrowserFor(runtime.GOOS, false)
}

func agyNoBrowserFor(goos string, wsl bool) bool {
	if settings.Load().SignInLinkOnly {
		return true
	}
	if goos == "windows" || goos == "android" || wsl {
		return true
	}
	if goos == "linux" && os.Getenv("DISPLAY") == "" && os.Getenv("WAYLAND_DISPLAY") == "" {
		return true
	}
	return false
}

// agyURLPattern matches https URLs while stopping at JSON/HTML delimiters
// (quotes, angle brackets, backslashes) so embedded JSON fields cannot bleed
// into an extracted URL.
var agyURLPattern = lazyre.New(`https://[^\s"'<>\\]+`)

// trimLoginURL removes trailing sentence punctuation from a matched https URL.
func trimLoginURL(u string) string {
	return strings.TrimRight(u, ".,;:)]}>\"'")
}

// safeVerifyHTTPS validates that raw is an https URL without embedded
// credentials, suitable for opening or copying in the UI.
func safeVerifyHTTPS(raw string) string {
	raw = trimLoginURL(strings.TrimSpace(raw))
	u, err := url.Parse(raw)
	if err != nil || u.Scheme != "https" || u.Host == "" || u.User != nil {
		return ""
	}
	return u.String()
}

// looksLikeVerifyContext reports whether a line or nearby lines indicate
// Google account verification (VALIDATION_REQUIRED / agy's prompt).
func looksLikeVerifyContext(s string) bool {
	low := strings.ToLower(s)
	return strings.Contains(low, "validation_required") ||
		strings.Contains(low, "verify your account") ||
		strings.Contains(low, "verify account") ||
		strings.Contains(low, "verification required") ||
		strings.Contains(low, "validation_url") ||
		strings.Contains(low, "validationurl")
}

// isExcludedVerifyURL rejects Google OAuth authorize/token endpoints and
// generic help pages so they are never mistaken for account verification links.
func isExcludedVerifyURL(u string, normInitial string) bool {
	if u == "" || (normInitial != "" && u == normInitial) {
		return true
	}
	parsed, err := url.Parse(u)
	if err != nil || parsed.Scheme != "https" || parsed.Host == "" || parsed.User != nil {
		return true
	}
	host := strings.ToLower(parsed.Hostname())
	switch host {
	case "support.google.com", "oauth2.googleapis.com":
		return true
	case "accounts.google.com":
		if strings.HasPrefix(parsed.Path, "/o/oauth2/") {
			return true
		}
	}
	return false
}

// looksLikeGoogleVerifyURL reports whether u is a Google verification URL
// (never matching standard /o/oauth2/ PKCE code_challenge URLs or arbitrary hosts).
func looksLikeGoogleVerifyURL(u, initialURL string) bool {
	norm := safeVerifyHTTPS(u)
	normInitial := safeVerifyHTTPS(initialURL)
	if isExcludedVerifyURL(norm, normInitial) {
		return false
	}
	parsed, err := url.Parse(norm)
	if err != nil {
		return false
	}
	host := strings.ToLower(parsed.Hostname())
	if host == "accounts.google.com" {
		return true
	}
	if strings.HasSuffix(host, ".google.com") {
		p := strings.ToLower(parsed.Path)
		return strings.Contains(p, "verify") || strings.Contains(p, "challenge") || strings.Contains(p, "validation")
	}
	return false
}

// extractEmbeddedErrorJSON slices a complete JSON object starting at
// `{"error":` even when surrounded by CLI log prefixes or trailing text.
func extractEmbeddedErrorJSON(b []byte) []byte {
	s := string(b)
	idx := strings.Index(s, `{"error":`)
	if idx < 0 {
		return nil
	}
	dec := json.NewDecoder(strings.NewReader(s[idx:]))
	var raw json.RawMessage
	if err := dec.Decode(&raw); err != nil {
		return nil
	}
	return raw
}

// extractAgyVerifyURL pulls a safe verification URL from agy CLI output lines,
// preferring structured JSON decoding (so \u0026 is unescaped cleanly) and
// ignoring the initial OAuth sign-in URL.
func extractAgyVerifyURL(lines []string, initialURL string) string {
	normInitial := safeVerifyHTTPS(initialURL)
	joined := strings.Join(lines, "\n")
	for _, candidate := range [][]byte{[]byte(joined), extractEmbeddedErrorJSON([]byte(joined))} {
		if len(candidate) == 0 {
			continue
		}
		if link, ok := Verification(candidate); ok && link != "" {
			if safe := safeVerifyHTTPS(link); safe != "" && !isExcludedVerifyURL(safe, normInitial) {
				return safe
			}
		}
	}
	sawVerify := false
	for _, line := range lines {
		if obj := extractEmbeddedErrorJSON([]byte(line)); len(obj) > 0 {
			if link, ok := Verification(obj); ok && link != "" {
				if safe := safeVerifyHTTPS(link); safe != "" && !isExcludedVerifyURL(safe, normInitial) {
					return safe
				}
			}
		}
		if looksLikeVerifyContext(line) {
			sawVerify = true
		}
		for _, m := range agyURLPattern.FindAllString(line, -1) {
			u := safeVerifyHTTPS(m)
			if isExcludedVerifyURL(u, normInitial) {
				continue
			}
			if sawVerify || looksLikeGoogleVerifyURL(u, normInitial) {
				return u
			}
		}
	}
	return ""
}

// hasAgySecret guards against echoing OAuth token fields or JWTs if agy prints
// diagnostic JSON on error.
func hasAgySecret(s string) bool {
	if strings.Contains(s, "eyJ") {
		return true
	}
	low := strings.ToLower(s)
	return strings.Contains(low, "refresh_token") ||
		strings.Contains(low, "access_token") ||
		strings.Contains(low, "id_token") ||
		strings.Contains(low, "client_secret") ||
		strings.Contains(low, "ya29.") ||
		strings.Contains(low, "1//") ||
		strings.Contains(low, "bearer ")
}

// agyLoginFailureMessage summarizes non-secret diagnostic lines from a failed
// `agy login` run, preserving any verification URL instead of truncating to
// only the final line.
func agyLoginFailureMessage(tail []string, verifyURL string) string {
	if verifyURL != "" {
		return VerifyMessage("Antigravity: Verify your account to continue.", verifyURL)
	}
	var kept []string
	for _, line := range tail {
		line = strings.TrimSpace(line)
		if line == "" || hasAgySecret(line) {
			continue
		}
		kept = append(kept, line)
	}
	if len(kept) == 0 {
		return "agy login didn't finish"
	}
	if len(kept) > 3 {
		kept = kept[len(kept)-3:]
	}
	return strings.Join(kept, "\n")
}

// classifyAgyCLIError turns `agy usage --json` stderr/stdout into a structured
// provider error without leaking saved credentials.
func classifyAgyCLIError(stderr, stdout []byte, exitErr error) error {
	combined := append(append([]byte(nil), stderr...), '\n')
	combined = append(combined, stdout...)
	low := strings.ToLower(string(combined))
	if strings.Contains(low, "expired or revoked") ||
		strings.Contains(low, "invalid_grant") ||
		strings.Contains(low, "invalid_rapt") {
		return &tokenRefused{status: http.StatusBadRequest, msg: "saved credentials are expired or revoked"}
	}
	// Parse any embedded Google RPC JSON object first so \u0026 in validation_url
	// and real HTTP error.code (e.g. 401 vs 403) are decoded accurately.
	if obj := extractEmbeddedErrorJSON(combined); len(obj) > 0 {
		if link, ok := Verification(obj); ok {
			safe := safeVerifyHTTPS(link)
			if isExcludedVerifyURL(safe, "") {
				safe = ""
			}
			return &codeAssistError{status: http.StatusForbidden, msg: VerifyMessage("Antigravity: Verify your account to continue.", safe)}
		}
		var rpc struct {
			Error struct {
				Code json.RawMessage `json:"code"`
			} `json:"error"`
		}
		_ = json.Unmarshal(obj, &rpc)
		status := http.StatusForbidden
		var strCode string
		if len(rpc.Error.Code) > 0 {
			var num int
			if err := json.Unmarshal(rpc.Error.Code, &num); err == nil && num >= 400 && num <= 599 {
				status = num
			} else {
				_ = json.Unmarshal(rpc.Error.Code, &strCode)
			}
		}
		if !hasAgySecret(string(obj)) {
			if msg := APIError(obj, ""); msg != "" {
				if strCode != "" && !strings.Contains(strings.ToLower(msg), strings.ToLower(strCode)) {
					msg += " (" + strCode + ")"
				}
				return &codeAssistError{status: status, msg: "Antigravity: " + msg}
			}
		}
	}
	lines := strings.Split(ansi.ReplaceAllString(string(combined), ""), "\n")
	if link := extractAgyVerifyURL(lines, ""); link != "" {
		return &codeAssistError{status: http.StatusForbidden, msg: VerifyMessage("Antigravity: Verify your account to continue.", link)}
	}
	if _, ok := Verification(combined); ok {
		return &codeAssistError{status: http.StatusForbidden, msg: VerifyMessage("Antigravity: Verify your account to continue.", "")}
	}
	if strings.Contains(low, "disabled in this account for violation of terms of service") {
		return &codeAssistError{status: http.StatusForbidden, msg: "Antigravity: This service has been disabled in this account for violation of Terms of Service."}
	}
	if strings.Contains(low, "account_inactive") {
		return &codeAssistError{status: http.StatusForbidden, msg: "Antigravity: account is not active (account_inactive)"}
	}
	if strings.Contains(low, "user location is not supported for the api use") {
		return &codeAssistError{status: http.StatusForbidden, msg: "Antigravity: User location is not supported for the API use."}
	}
	if strings.Contains(low, "reauth") {
		return &tokenRefused{status: http.StatusBadRequest, msg: "saved credentials are expired or revoked"}
	}
	// Diagnostics may contain the sign-in. Only report the process error.
	return fmt.Errorf("agy usage --json failed: %w", exitErr)
}

// startAgyCLISignIn runs `agy login` (or `agy login --no-browser`) in an
// isolated temp home and stores the unified sign-in it writes. When
// expectUser != "" (chained after the temporary legacy consent), a sign-in
// to another email fails without overwriting the first account.
func startAgyCLISignIn(s *signInFlow, expectUser string) error {
	cli, ok := findAgyCLI()
	if !ok {
		return errNoAgyCLI
	}
	dir, err := appdir.MkdirTemp("", "moepie-agy-signin-")
	if err != nil {
		return err
	}
	cleanup := func() { _ = os.RemoveAll(dir) }
	for _, sub := range []string{".config", ".cache", filepath.Join(".local", "share"), filepath.Join("AppData", "Roaming"), filepath.Join("AppData", "Local")} {
		_ = os.MkdirAll(filepath.Join(dir, sub), 0o700)
	}
	noBrowser := agyNoBrowserFor(runtime.GOOS, cli.wsl != nil)
	args := []string{"login"}
	if noBrowser {
		args = append(args, "--no-browser")
	}
	ctx, cancel := context.WithCancel(context.Background())
	cmd := cli.command(ctx, args...)
	cmd.Dir = dir
	cmd.Env = netproxy.EnvWith(s.proxy, cli.env(os.Environ(), dir))
	shimmed := !noBrowser && cli.wsl == nil && agyBrowserShim(dir, cmd)
	in, err := cmd.StdinPipe()
	if err != nil {
		cancel()
		cleanup()
		return err
	}
	out, err := cmd.StdoutPipe()
	if err != nil {
		cancel()
		cleanup()
		return err
	}
	cmd.Stderr = cmd.Stdout
	if err := cmd.Start(); err != nil {
		cancel()
		cleanup()
		return err
	}
	ac := &agyCLISignIn{in: in, noBrowser: noBrowser}
	s.mu.Lock()
	s.stop, s.agy = cancel, ac
	s.mu.Unlock()

	printed := make(chan string, 1)
	exited := make(chan string, 1)
	var said lastSaid
	agyLogins.Add(1)
	go func() {
		defer agyLogins.Done()
		defer cleanup()
		sc := bufio.NewScanner(out)
		var tail []string
		initialURL := ""
		verifyURL := ""
		sawVerify := false
		for sc.Scan() {
			line := strings.TrimSpace(ansi.ReplaceAllString(sc.Text(), ""))
			if line != "" {
				tail = append(tail, line)
				said.set(line)
				if looksLikeVerifyContext(line) {
					sawVerify = true
				}
				if verifyURL == "" {
					for _, cand := range [][]byte{[]byte(line), extractEmbeddedErrorJSON([]byte(line))} {
						if len(cand) == 0 {
							continue
						}
						if link, ok := Verification(cand); ok && link != "" {
							if safe := safeVerifyHTTPS(link); !isExcludedVerifyURL(safe, safeVerifyHTTPS(initialURL)) {
								verifyURL = safe
								s.mu.Lock()
								if s.st.State == "waiting" {
									s.st.VerifyURL = verifyURL
								}
								s.mu.Unlock()
								break
							}
						}
					}
				}
			}
			for _, m := range agyURLPattern.FindAllString(line, -1) {
				u := trimLoginURL(m)
				if u == "" {
					continue
				}
				if initialURL == "" {
					initialURL = u
					select {
					case printed <- u:
					default:
					}
					continue
				}
				if verifyURL == "" {
					safe := safeVerifyHTTPS(u)
					if !isExcludedVerifyURL(safe, safeVerifyHTTPS(initialURL)) && (sawVerify || looksLikeGoogleVerifyURL(safe, initialURL)) {
						verifyURL = safe
						s.mu.Lock()
						if s.st.State == "waiting" {
							s.st.VerifyURL = verifyURL
						}
						s.mu.Unlock()
					}
				}
			}
		}
		err := cmd.Wait()
		cancel()
		forgetAccountCaches()
		if verifyURL == "" {
			verifyURL = extractAgyVerifyURL(tail, initialURL)
		}
		msg := agyLoginFailureMessage(tail, verifyURL)
		if err == nil {
			user, plan, lerr := agyCLISignedIn(s, dir, expectUser)
			if lerr == nil {
				s.finish(SignInState{State: "done", User: user, Plan: plan})
				return
			}
			msg = lerr.Error()
		}
		select {
		case exited <- msg:
		default:
		}
		s.finish(SignInState{State: "failed", Error: msg, VerifyURL: verifyURL})
	}()

	grace := time.After(linkWait)
	select {
	case u := <-printed:
		port := claudeCallbackPort(u)
		ac.mu.Lock()
		ac.port = port
		ac.mu.Unlock()
		// When agyBrowserShim intercepted agy's launcher, agy opened nothing;
		// keep st.Opened = false so desktop openSignIn, magpie web's window.open,
		// CLI's openInBrowser, and chained 302 redirects open u in the user's
		// real browser, surface openError, and honor SignInLinkOnly uniformly.
		s.mu.Lock()
		s.st.URL = u
		s.st.Opened = !noBrowser && !shimmed
		s.st.PasteCode = noBrowser
		s.st.PasteCallback = !noBrowser && port != ""
		s.mu.Unlock()
		return nil
	case msg := <-exited:
		return errors.New(msg)
	case <-grace:
		cancel()
		if last := said.get(); last != "" {
			return errors.New("agy login gave no link to open: " + last)
		}
		return fmt.Errorf("agy login gave no link to open in %s", linkWait)
	}
}

// agyBrowserShim puts launchers that open nothing in front of agy's PATH
// on Linux and macOS. agy opens its sign-in page with xdg-open (open on a
// Mac) and its own environment, whose HOME and XDG_* are the temp home
// magpie gives it: Chrome on Linux then started on a profile of its own,
// at its first-run terms, signed in to nothing. agy prints the link as it
// does, and magpie opens it with the reader's own environment instead.
// It says whether the shims are in place.
func agyBrowserShim(dir string, cmd *exec.Cmd) bool {
	if runtime.GOOS != "linux" && runtime.GOOS != "darwin" {
		return false
	}
	bin := filepath.Join(dir, ".moepie-bin")
	if err := os.MkdirAll(bin, 0o700); err != nil {
		return false
	}
	for _, name := range []string{"xdg-open", "open", "sensible-browser", "x-www-browser", "gio", "wslview"} {
		if err := os.WriteFile(filepath.Join(bin, name), []byte("#!/bin/sh\nexit 0\n"), 0o700); err != nil {
			return false
		}
	}
	path := ""
	for i, kv := range cmd.Env {
		if k, v, ok := strings.Cut(kv, "="); ok && strings.EqualFold(k, "PATH") {
			path = v
			cmd.Env = append(cmd.Env[:i:i], cmd.Env[i+1:]...)
			break
		}
	}
	if path == "" {
		path = os.Getenv("PATH")
	}
	cmd.Env = append(cmd.Env, "PATH="+bin+string(os.PathListSeparator)+path, "BROWSER=true")
	return true
}

// agyCLISignedIn reads the token file `agy login` wrote in isolated home
// dir and stores it in logins.json through s.keep.
func agyCLISignedIn(s *signInFlow, dir, expectUser string) (user, plan string, err error) {
	raw, err := agyFileSlots(dir).Read(context.Background())
	if err != nil {
		return "", "", fmt.Errorf("agy signed in, but kept no sign-in magpie can read (%v)", err)
	}
	parsed, err := agyParse(raw)
	if err != nil || parsed.refreshToken() == "" || parsed.Email == "" {
		return "", "", errors.New("agy signed in, but kept no account or refresh token")
	}
	if expectUser != "" && !strings.EqualFold(parsed.Email, expectUser) {
		return "", "", fmt.Errorf("the second sign-in was to %s, not %s: %s is kept for agy 1.5.29 and earlier alone; sign in again and pick %s both times", parsed.Email, expectUser, expectUser, expectUser)
	}
	expMs := int64(0)
	if exp := parsed.expiry(); !exp.IsZero() {
		expMs = exp.UnixMilli()
	}
	if agyUnified(raw) {
		var meta agyUnifiedJSON
		_ = json.Unmarshal([]byte(raw), &meta)
		a := googleAuth{
			AccessToken:  parsed.accessToken(),
			RefreshToken: parsed.refreshToken(),
			Expiry:       expMs,
			Client:       agyClientUnified,
		}
		if err := s.keep(func() error { return addAgyUnifiedLogin(parsed.Email, meta.Tier, a, raw) }); err != nil {
			return "", "", err
		}
		if a.AccessToken != "" && a.Expiry > 0 {
			googleState.Lock()
			googleState.tokens[a.RefreshToken] = a
			googleState.Unlock()
		}
		return parsed.Email, meta.Tier, nil
	}
	// An older agy (<= 1.5.29) wrote a legacy-track sign-in.
	a := googleAuth{
		AccessToken:  parsed.accessToken(),
		RefreshToken: parsed.refreshToken(),
		Expiry:       expMs,
	}
	if err := s.keep(func() error { return addGoogleLogin("antigravity", parsed.Email, "", a) }); err != nil {
		return "", "", err
	}
	return parsed.Email, "", nil
}

// agyPaste finishes an `agy login` flow from a pasted authorization code or
// callback URL.
func (s *signInFlow) agyPaste(raw string) error {
	raw = strings.TrimSpace(raw)
	if raw == "" {
		return errors.New("paste the authorization code or callback URL from the browser")
	}
	s.mu.Lock()
	st, ac := s.st, s.agy
	s.mu.Unlock()
	if st.State != "waiting" {
		return errors.New("this sign-in is over; start it again")
	}
	ac.mu.Lock()
	port, in, noBrowser := ac.port, ac.in, ac.noBrowser
	ac.mu.Unlock()
	if !noBrowser {
		u, err := url.Parse(raw)
		if err != nil || (u.Scheme != "http" && u.Scheme != "https") || port == "" || u.Port() != port || !isLoopback(u.Hostname()) || u.Query().Get("code") == "" {
			return errors.New("that address isn't from this sign-in: paste the one its browser tab ended on")
		}
		ctx, cancel := context.WithTimeout(context.Background(), 30*time.Second)
		defer cancel()
		req, err := http.NewRequestWithContext(ctx, http.MethodGet, "http://localhost:"+port+u.RequestURI(), nil)
		if err != nil {
			return err
		}
		c := http.Client{CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }}
		res, err := c.Do(req)
		if err != nil {
			return errors.New("agy didn't take that address: " + err.Error())
		}
		res.Body.Close()
	} else {
		if _, err := io.WriteString(in, raw+"\n"); err != nil {
			return errors.New("the sign-in is over; start it again")
		}
	}
	select {
	case <-s.done:
	case <-time.After(time.Minute):
		return errors.New("the sign-in is still finishing; magpie shows the account when it's done")
	}
	switch st := s.status(); st.State {
	case "done":
		return nil
	case "failed":
		return errors.New(st.Error)
	}
	return errors.New("the sign-in was canceled")
}

// agyRefreshUnified is the renewal hook shared by import, switching and
// gateway requests. The CLI status command can succeed with an expired token.
var agyRefreshUnified = agyRefreshUnifiedCLI

func agyRefreshUnifiedCLI(ctx context.Context, raw string) (string, error) {
	result, err := agyUsage(ctx, raw, true)
	return result.signIn, err
}

type agyUsageResult struct {
	signIn string
	output []byte
}

type agyUsageKey struct {
	refresh string
	renew   bool
}

type agyRefreshCall struct {
	done chan struct{}
	out  agyUsageResult
	err  error
}

var agyRefreshing = struct {
	sync.Mutex
	m map[agyUsageKey]*agyRefreshCall
}{m: map[agyUsageKey]*agyRefreshCall{}}

// Share simultaneous reads of the same sign-in. Reading a live token
// cannot stand in for proving a refresh token works during import.
func agyUsage(ctx context.Context, raw string, renew bool) (agyUsageResult, error) {
	s, err := agyParse(raw)
	if err != nil || !agyUnified(raw) || s.refreshToken() == "" {
		return agyUsageResult{}, errors.New("its sign-in can't be renewed: sign in to it again")
	}
	key := agyUsageKey{s.refreshToken(), renew}
	agyRefreshing.Lock()
	c, busy := agyRefreshing.m[key]
	if !busy {
		c = &agyRefreshCall{done: make(chan struct{})}
		agyRefreshing.m[key] = c
	}
	agyRefreshing.Unlock()
	if busy {
		select {
		case <-c.done:
		case <-ctx.Done():
			return agyUsageResult{}, ctx.Err()
		}
	} else {
		c.out, c.err = agyUsageCLI(ctx, raw, renew)
		agyRefreshing.Lock()
		close(c.done)
		delete(agyRefreshing.m, key)
		agyRefreshing.Unlock()
	}
	if c.err != nil {
		return agyUsageResult{}, c.err
	}
	fresh, ok := agyUnifiedOf(c.out.signIn)
	if !ok || fresh.accessToken() == "" || !fresh.expiry().After(time.Now()) {
		return agyUsageResult{}, errors.New("agy didn't return a live unified sign-in")
	}
	if s.Email != "" && !strings.EqualFold(fresh.Email, s.Email) {
		return agyUsageResult{}, errors.New("agy returned a different account")
	}
	return c.out, nil
}

// agy usage makes an authenticated request and writes any renewed token
// back into the isolated home. Keep stderr separate from its JSON reply.
func agyUsageCLI(ctx context.Context, raw string, renew bool) (agyUsageResult, error) {
	cli, ok := findAgyCLI()
	if !ok {
		return agyUsageResult{}, errNoAgyCLI
	}
	if renew {
		var m map[string]any
		if err := json.Unmarshal([]byte(raw), &m); err != nil {
			return agyUsageResult{}, errors.New("its sign-in can't be read")
		}
		tok, _ := m["token"].(map[string]any)
		if tok == nil {
			return agyUsageResult{}, errors.New("its sign-in can't be read")
		}
		tok["expiry"] = "2000-01-01T00:00:00Z"
		seeded, err := json.Marshal(m)
		if err != nil {
			return agyUsageResult{}, err
		}
		raw = string(seeded)
	}
	dir, err := appdir.MkdirTemp("", "moepie-agy-refresh-")
	if err != nil {
		return agyUsageResult{}, err
	}
	defer os.RemoveAll(dir)
	for _, sub := range []string{".config", ".cache", filepath.Join(".local", "share"), filepath.Join("AppData", "Roaming"), filepath.Join("AppData", "Local")} {
		_ = os.MkdirAll(filepath.Join(dir, sub), 0o700)
	}
	slots := agyFileSlots(dir)
	if err := slots.Write(ctx, raw); err != nil {
		return agyUsageResult{}, err
	}
	ctx, cancel := context.WithTimeout(ctx, 25*time.Second)
	defer cancel()
	cmd := cli.probe(ctx, "usage", "--json")
	cmd.Dir = dir
	cmd.Env = netproxy.EnvWith(netproxy.Choice(ctx), cli.env(os.Environ(), dir))
	out, err := cmd.Output()
	if ctx.Err() != nil {
		return agyUsageResult{}, ctx.Err()
	}
	if err != nil {
		var exit *exec.ExitError
		if errors.As(err, &exit) {
			return agyUsageResult{}, classifyAgyCLIError(exit.Stderr, out, err)
		}
		return agyUsageResult{}, fmt.Errorf("agy usage --json failed: %w", err)
	}
	refreshed, err := slots.unified.Read(ctx)
	if err != nil {
		return agyUsageResult{}, fmt.Errorf("agy didn't keep the sign-in: %w", err)
	}
	return agyUsageResult{signIn: refreshed, output: out}, nil
}
