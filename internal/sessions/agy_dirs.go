package sessions

import (
	"context"
	"encoding/json"
	"os"
	"path/filepath"
	"runtime"
	"slices"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/yetone/magpie/internal/appdir"
	"github.com/yetone/magpie/internal/proc"
	"github.com/yetone/magpie/internal/settings"
)

// Tool-agnostic multi-directory discovery for Antigravity CLI (agy) and
// user-configured extra session folders across agents.
//
// Some launchers isolate each agy session by passing --app-data-dir (and
// optionally --gemini-dir) on agy's command line, or by setting GEMINI_HOME.
// Rather than hardcoding any third-party tool's path, magpie:
//  1. Inspects running agy processes' own --app-data-dir / --gemini-dir flags
//     (throttled, using internal/proc) and persists discovered app-data folders
//     in agy-dirs.json inside settings.Dir() so finished sessions stay visible.
//  2. Scans verified sibling agy slots beside a discovered custom app-data dir
//     (requiring both brain/ and conversations/ or conversation_summaries.db)
//     so slots that finished before magpie started are picked up too.
//  3. Honors user-configured SessionReads.ExtraDirs[agent] (supporting exact
//     folders, parent folders containing agent stores, glob patterns, ~ and
//     env vars).

const (
	agyProcRefresh   = 15 * time.Second
	agyProcTimeout   = 2 * time.Second
	maxSiblingScan   = 512
	agyDirsCacheFile = "agy-dirs.json"
)

// agyProcList is overridden in tests to supply synthetic running processes.
var agyProcList = defaultAgyProcList

func defaultAgyProcList(ctx context.Context) ([]proc.Process, error) {
	if testing.Testing() {
		return nil, nil
	}
	list, err := proc.List(ctx, "agy")
	if runtime.GOOS == "windows" {
		if more, err2 := proc.List(ctx, "antigravity-cli"); err2 == nil {
			list = append(list, more...)
		}
	}
	return list, err
}

var agyRefreshMu sync.Mutex

var agyDiscovered struct {
	sync.Mutex
	at      time.Time
	dirPath string   // settings.Dir() this snapshot came from
	saved   []string // persisted discovered dirs
	auto    []string // effective auto-discovered dirs (saved + live + siblings)
}

func resetAgyDirs() {
	agyDiscovered.Lock()
	agyDiscovered.at = time.Time{}
	agyDiscovered.dirPath = ""
	agyDiscovered.saved = nil
	agyDiscovered.auto = nil
	agyDiscovered.Unlock()
}

// AgyDirs returns every Antigravity CLI app-data directory to read:
// default AgyDir() first, then GEMINI_HOME (if set), user-configured
// SessionReads.ExtraDirs["agy"], and auto-discovered --app-data-dir stores.
func AgyDirs() []string {
	home, _ := os.UserHomeDir()
	def := AgyDir()
	out := []string{}
	seen := map[string]bool{}
	var seenInfo []os.FileInfo
	add := func(d string) {
		if d == "" {
			return
		}
		d = filepath.Clean(d)
		k := pathKey(d)
		if seen[k] {
			return
		}
		if fi, err := os.Stat(d); err == nil {
			if slices.ContainsFunc(seenInfo, func(o os.FileInfo) bool { return os.SameFile(o, fi) }) {
				seen[k] = true
				return
			}
			seenInfo = append(seenInfo, fi)
		}
		seen[k] = true
		out = append(out, d)
	}
	add(def)
	add(filepath.Join(filepath.Dir(def), "antigravity-acp"))
	if gh := appdir.Getenv("GEMINI_HOME"); gh != "" {
		base := expandHomePath(gh, home)
		add(filepath.Join(base, "antigravity-cli"))
		add(filepath.Join(base, "antigravity-acp"))
	}
	for _, d := range extraDirsFor("agy", isAgyDataDir) {
		add(d)
	}
	if Reads("agy") {
		for _, d := range AgyAutoDirs() {
			add(d)
		}
	}
	return out
}

// AgyAutoDirs returns auto-discovered agy app-data directories beyond the
// default AgyDir() (from running agy processes' --app-data-dir flags,
// persisted across restarts in agy-dirs.json, plus verified sibling slots).
func AgyAutoDirs() []string {
	if !Reads("agy") {
		return nil
	}
	cfgDir := settings.Dir()
	now := time.Now()

	agyDiscovered.Lock()
	if agyDiscovered.dirPath == cfgDir && !agyDiscovered.at.IsZero() && now.Sub(agyDiscovered.at) < agyProcRefresh {
		got := slices.Clone(agyDiscovered.auto)
		agyDiscovered.Unlock()
		return got
	}
	agyDiscovered.Unlock()

	agyRefreshMu.Lock()
	defer agyRefreshMu.Unlock()

	now = time.Now()
	agyDiscovered.Lock()
	if agyDiscovered.dirPath == cfgDir && !agyDiscovered.at.IsZero() && now.Sub(agyDiscovered.at) < agyProcRefresh {
		got := slices.Clone(agyDiscovered.auto)
		agyDiscovered.Unlock()
		return got
	}
	prevSaved := slices.Clone(agyDiscovered.saved)
	sameCfg := agyDiscovered.dirPath == cfgDir
	agyDiscovered.Unlock()

	home, _ := os.UserHomeDir()
	defDir := AgyDir()
	defKey := pathKey(defDir)
	acpKey := pathKey(filepath.Join(filepath.Dir(defDir), "antigravity-acp"))

	loadedOK := true
	if !sameCfg {
		var loaded []string
		loaded, loadedOK = loadAgyDirsFile(filepath.Join(cfgDir, agyDirsCacheFile))
		if loadedOK {
			prevSaved = loaded
		}
	}

	ctx, cancel := context.WithTimeout(context.Background(), agyProcTimeout)
	procs, _ := agyProcList(ctx)
	cancel()

	geminiEnv := appdir.Getenv("GEMINI_HOME")
	var live []string
	for _, p := range procs {
		if d := parseAgyProcArgs(p.Args, home, geminiEnv); d != "" && pathKey(d) != defKey && pathKey(d) != acpKey && isAgyDataDir(d) {
			live = append(live, d)
		}
	}

	// Keep persisted directories that still exist, merge live ones, and expand
	// verified sibling slots sharing the same custom parent directory.
	seen := map[string]bool{defKey: true, acpKey: true}
	var merged []string
	addUnique := func(d string) {
		if d == "" {
			return
		}
		d = filepath.Clean(d)
		k := pathKey(d)
		if seen[k] {
			return
		}
		seen[k] = true
		merged = append(merged, d)
	}
	for _, d := range prevSaved {
		if isAgyDataDir(d) {
			addUnique(d)
		}
	}
	for _, d := range live {
		addUnique(d)
	}
	baseCount := len(merged)
	for i := 0; i < baseCount; i++ {
		for _, sib := range scanAgySiblings(merged[i], home) {
			addUnique(sib)
		}
	}
	slices.Sort(merged)

	// Never overwrite agy-dirs.json if reading/parsing it failed (prevent data loss).
	if loadedOK && cfgDir != "" && !slices.Equal(merged, prevSaved) && (len(merged) > 0 || len(prevSaved) > 0) {
		saveAgyDirsFile(filepath.Join(cfgDir, agyDirsCacheFile), merged)
	}

	agyDiscovered.Lock()
	agyDiscovered.at = now
	if loadedOK {
		agyDiscovered.dirPath = cfgDir
		agyDiscovered.saved = slices.Clone(merged)
	}
	agyDiscovered.auto = slices.Clone(merged)
	agyDiscovered.Unlock()

	return merged
}

// parseAgyProcArgs extracts the effective agy app-data directory from a
// process command line when it invokes agy with --app-data-dir or --gemini-dir.
// Returns "" if the process is not agy or uses the default location.
func parseAgyProcArgs(cmdLine, home, geminiEnv string) string {
	argv := splitProcArgs(cmdLine)
	if len(argv) < 2 {
		return ""
	}
	if !isAgyBinary(argv[0]) {
		return ""
	}
	var geminiDir, appDataDir string
	for i := 1; i < len(argv); i++ {
		arg := argv[i]
		switch {
		case arg == "--gemini-dir" && i+1 < len(argv):
			i++
			geminiDir = argv[i]
		case strings.HasPrefix(arg, "--gemini-dir="):
			geminiDir = strings.TrimPrefix(arg, "--gemini-dir=")
		case arg == "--app-data-dir" && i+1 < len(argv):
			i++
			appDataDir = argv[i]
		case strings.HasPrefix(arg, "--app-data-dir="):
			appDataDir = strings.TrimPrefix(arg, "--app-data-dir=")
		}
	}
	if appDataDir == "" && geminiDir == "" {
		return ""
	}
	base := ""
	if geminiDir != "" {
		base = filepath.Clean(expandHomePath(geminiDir, home))
	} else if geminiEnv != "" {
		base = filepath.Clean(expandHomePath(geminiEnv, home))
	} else if home != "" {
		base = filepath.Join(home, ".gemini")
	}
	if appDataDir == "" {
		if base == "" {
			return ""
		}
		return filepath.Clean(filepath.Join(base, "antigravity-cli"))
	}
	val := expandHomePath(appDataDir, home)
	if filepath.IsAbs(val) || isWindowsAbs(val) {
		return filepath.Clean(val)
	}
	if base == "" {
		return ""
	}
	return filepath.Clean(filepath.Join(base, val))
}

func isAgyBinary(arg0 string) bool {
	s := strings.TrimSpace(arg0)
	if s == "" {
		return false
	}
	if i := strings.LastIndexAny(s, `/\`); i >= 0 {
		s = s[i+1:]
	}
	s = strings.ToLower(s)
	s = strings.TrimSuffix(s, ".exe")
	return s == "agy" || s == "antigravity-cli"
}

// splitProcArgs tokenizes a process command line.
// On Windows (or for Windows .exe command lines), single quotes are literal
// path characters (e.g. C:\Users\O'Brien\...) and double-quoted strings follow
// CommandLineToArgvW backslash-escaping rules so trailing backslashes never
// swallow the closing quote.
func splitProcArgs(s string) []string {
	if runtime.GOOS == "windows" || looksWindowsCmd(s) {
		return splitWinCmdLine(s)
	}
	return splitPosixCmdLine(s)
}

func looksWindowsCmd(s string) bool {
	t := strings.TrimSpace(s)
	if len(t) == 0 {
		return false
	}
	if t[0] == '"' {
		if end := strings.IndexByte(t[1:], '"'); end > 0 {
			t = t[1 : 1+end]
		}
	} else if sp := strings.IndexAny(t, " \t"); sp > 0 {
		t = t[:sp]
	}
	low := strings.ToLower(t)
	return strings.HasSuffix(low, ".exe") || isWindowsAbs(t)
}

func splitWinCmdLine(s string) []string {
	var out []string
	var cur strings.Builder
	inToken := false
	inQuote := false
	for i := 0; i < len(s); {
		c := s[i]
		if !inQuote && (c == ' ' || c == '\t' || c == '\r' || c == '\n') {
			if inToken {
				out = append(out, cur.String())
				cur.Reset()
				inToken = false
			}
			i++
			continue
		}
		if c == '\\' {
			slashes := 0
			for i < len(s) && s[i] == '\\' {
				slashes++
				i++
			}
			inToken = true
			if i < len(s) && s[i] == '"' {
				for k := 0; k < slashes/2; k++ {
					cur.WriteByte('\\')
				}
				if slashes%2 == 1 {
					cur.WriteByte('"')
				} else {
					inQuote = !inQuote
				}
				i++
			} else {
				for k := 0; k < slashes; k++ {
					cur.WriteByte('\\')
				}
			}
			continue
		}
		if c == '"' {
			inToken = true
			if inQuote && i+1 < len(s) && s[i+1] == '"' {
				cur.WriteByte('"')
				i += 2
			} else {
				inQuote = !inQuote
				i++
			}
			continue
		}
		cur.WriteByte(c)
		inToken = true
		i++
	}
	if inToken {
		out = append(out, cur.String())
	}
	return out
}

func splitPosixCmdLine(s string) []string {
	var out []string
	var cur strings.Builder
	inToken := false
	var quote byte
	for i := 0; i < len(s); i++ {
		c := s[i]
		if quote != 0 {
			if c == quote {
				quote = 0
				continue
			}
			if c == '\\' && quote == '"' && i+1 < len(s) && (s[i+1] == '"' || s[i+1] == '\\') {
				cur.WriteByte(s[i+1])
				i++
				continue
			}
			cur.WriteByte(c)
			continue
		}
		switch c {
		case ' ', '\t', '\r', '\n':
			if inToken {
				out = append(out, cur.String())
				cur.Reset()
				inToken = false
			}
		case '"', '\'':
			quote = c
			inToken = true
		default:
			cur.WriteByte(c)
			inToken = true
		}
	}
	if inToken {
		out = append(out, cur.String())
	}
	return out
}

func isWindowsAbs(p string) bool {
	return len(p) >= 3 && ((p[0] >= 'A' && p[0] <= 'Z') || (p[0] >= 'a' && p[0] <= 'z')) && p[1] == ':' && (p[2] == '\\' || p[2] == '/')
}

// isAntigravityAppDir says whether dir is the Antigravity desktop app's data
// folder, stable's or Insiders', on this computer or in another's ~/.gemini
// (a WSL distro's). The app keeps it as agy keeps its own, so ~/.gemini given
// as one of agy's folders would take it for agy's, whose sessions can be
// deleted; the app's are read as its own, and never deleted
// (antigravity_app.go).
func isAntigravityAppDir(dir string) bool {
	if sameDir(dir, AntigravityAppDir()) || sameDir(dir, AntigravityInsidersDir()) {
		return true
	}
	dir = filepath.Clean(dir)
	base := strings.ToLower(filepath.Base(dir))
	return (base == "antigravity" || base == "antigravity-insiders") && strings.EqualFold(filepath.Base(filepath.Dir(dir)), ".gemini")
}

func isAgyDataDir(dir string) bool {
	if dir == "" || isAntigravityAppDir(dir) {
		return false
	}
	if fi, err := os.Stat(filepath.Join(dir, "brain")); err == nil && fi.IsDir() {
		return true
	}
	if fi, err := os.Stat(filepath.Join(dir, "conversations")); err == nil && fi.IsDir() {
		return true
	}
	if fi, err := os.Stat(filepath.Join(dir, "conversation_summaries.db")); err == nil && !fi.IsDir() {
		return true
	}
	return false
}

// isAgySlotSibling requires two agy-specific markers (brain/ plus either
// conversations/ or conversation_summaries.db) so sibling scanning never picks
// up unrelated folders.
func isAgySlotSibling(dir string) bool {
	fi, err := os.Stat(filepath.Join(dir, "brain"))
	if err != nil || !fi.IsDir() || isAntigravityAppDir(dir) {
		return false
	}
	if ci, err := os.Stat(filepath.Join(dir, "conversations")); err == nil && ci.IsDir() {
		return true
	}
	if si, err := os.Stat(filepath.Join(dir, "conversation_summaries.db")); err == nil && !si.IsDir() {
		return true
	}
	return false
}

func scanAgySiblings(discoveredDir, home string) []string {
	parent := filepath.Dir(filepath.Clean(discoveredDir))
	if parent == "" || parent == filepath.Clean(discoveredDir) {
		return nil
	}
	pk := pathKey(parent)
	if pk == pathKey(home) || pk == pathKey(os.TempDir()) || pk == pathKey(filepath.Join(home, ".gemini")) {
		return nil
	}
	entries := readDirectory(parent)
	if len(entries) == 0 {
		return nil
	}
	if len(entries) > maxSiblingScan {
		entries = entries[:maxSiblingScan]
	}
	var out []string
	for _, e := range entries {
		if !e.IsDir() {
			continue
		}
		sub := filepath.Join(parent, e.Name())
		if isAgySlotSibling(sub) {
			out = append(out, sub)
		}
	}
	return out
}

func loadAgyDirsFile(path string) ([]string, bool) {
	b, err := os.ReadFile(path)
	if err != nil {
		if os.IsNotExist(err) {
			return nil, true
		}
		return nil, false
	}
	if len(strings.TrimSpace(string(b))) == 0 {
		return nil, true
	}
	var dirs []string
	if json.Unmarshal(b, &dirs) != nil {
		return nil, false
	}
	return dirs, true
}

func saveAgyDirsFile(path string, dirs []string) {
	dir := filepath.Dir(path)
	if err := os.MkdirAll(dir, 0o755); err != nil {
		return
	}
	b, err := json.MarshalIndent(dirs, "", "  ")
	if err != nil {
		return
	}
	f, err := os.CreateTemp(dir, "agy-dirs-*.tmp")
	if err != nil {
		return
	}
	tmp := f.Name()
	if _, err := f.Write(append(b, '\n')); err != nil {
		_ = f.Close()
		_ = os.Remove(tmp)
		return
	}
	if err := f.Close(); err != nil {
		_ = os.Remove(tmp)
		return
	}
	_ = os.Chmod(tmp, 0o600)
	if err := os.Rename(tmp, path); err != nil {
		_ = os.Remove(tmp)
	}
}

// extraDirsFor expands user-configured SessionReads.ExtraDirs[agent] entries.
// Each entry may be a direct agent directory, a glob pattern (e.g. ".../*"),
// or a parent directory whose immediate children match isStore.
func extraDirsFor(agent string, isStore func(string) bool) []string {
	r := settings.Shared().SessionReads
	if r == nil || len(r.ExtraDirs) == 0 {
		return nil
	}
	raw := r.ExtraDirs[agent]
	if len(raw) == 0 {
		return nil
	}
	home, _ := os.UserHomeDir()
	var out []string
	seen := map[string]bool{}
	add := func(d string) {
		d = filepath.Clean(d)
		k := pathKey(d)
		if !seen[k] {
			seen[k] = true
			out = append(out, d)
		}
	}
	for _, pat := range raw {
		expanded := expandUserPath(pat, home)
		if expanded == "" {
			continue
		}
		// Prefer literal existing directory before globbing so paths containing '['
		// (e.g. D:\Work\[AI]\sessions) are handled literally.
		isLiteralDir := false
		if fi, err := os.Stat(expanded); err == nil && fi.IsDir() {
			isLiteralDir = true
		}
		if !isLiteralDir && strings.ContainsAny(expanded, "*?[") {
			matches, _ := filepath.Glob(expanded)
			if len(matches) > maxSiblingScan {
				matches = matches[:maxSiblingScan]
			}
			for _, m := range matches {
				if isStore == nil || isStore(m) {
					add(m)
				}
			}
			continue
		}
		if isStore == nil || isStore(expanded) {
			add(expanded)
			continue
		}
		// Parent folder containing per-session/per-profile stores.
		entries := readDirectory(expanded)
		if len(entries) > maxSiblingScan {
			entries = entries[:maxSiblingScan]
		}
		for _, e := range entries {
			if !e.IsDir() {
				continue
			}
			sub := filepath.Join(expanded, e.Name())
			if isStore(sub) {
				add(sub)
			}
		}
	}
	return out
}

func expandHomePath(p, home string) string {
	p = strings.TrimSpace(p)
	if p == "" || home == "" {
		return p
	}
	if p == "~" {
		return home
	}
	if strings.HasPrefix(p, "~/") || strings.HasPrefix(p, `~\`) {
		return filepath.Join(home, p[2:])
	}
	return p
}

func expandUserPath(p, home string) string {
	p = strings.TrimSpace(p)
	if p == "" {
		return ""
	}
	p = expandWinEnv(p)
	p = os.ExpandEnv(p)
	return expandHomePath(p, home)
}

// expandWinEnv expands %VAR% placeholders (e.g. %APPDATA%, %USERPROFILE%).
func expandWinEnv(s string) string {
	if !strings.Contains(s, "%") {
		return s
	}
	var out strings.Builder
	for i := 0; i < len(s); {
		if s[i] == '%' {
			if end := strings.IndexByte(s[i+1:], '%'); end > 0 {
				name := s[i+1 : i+1+end]
				if v, ok := os.LookupEnv(name); ok {
					out.WriteString(v)
					i += end + 2
					continue
				}
			}
		}
		out.WriteByte(s[i])
		i++
	}
	return out.String()
}

func pathKey(p string) string {
	p = filepath.Clean(p)
	if runtime.GOOS == "windows" || runtime.GOOS == "darwin" {
		return strings.ToLower(p)
	}
	return p
}

func isClaudeStore(dir string) bool {
	fi, err := os.Stat(filepath.Join(dir, "projects"))
	return err == nil && fi.IsDir()
}

func isCodexStore(dir string) bool {
	for _, sub := range []string{"sessions", "archived_sessions"} {
		if fi, err := os.Stat(filepath.Join(dir, sub)); err == nil && fi.IsDir() {
			return true
		}
	}
	return false
}
