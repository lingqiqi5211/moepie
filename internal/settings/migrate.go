package settings

import (
	"io"
	"os"
	"path/filepath"
	"runtime"
	"slices"
	"strings"

	"github.com/yetone/magpie/internal/appdir"
)

// webMigrateSkip matches Chromium caches and lockfiles that must not be
// copied when migrating a legacy Windows WebView2 profile into
// %LOCALAPPDATA%\moepie\webview2.
var webMigrateSkip = []string{
	"Cache", "Code Cache", "GPUCache", "ShaderCache", "GrShaderCache",
	"GraphiteDawnCache", "GPUPersistentCache", "DawnCache", "DawnGraphiteCache",
	"DawnWebGPUCache", "Crashpad", "BrowserMetrics", "BrowserMetrics-spare.pma",
	"CrashpadMetrics-active.pma", "component_crx_cache", "extensions_crx_cache",
	"lockfile",
}

// Migrate carries the files of an install that predates the moepie folder
// layout over: ~/.config/magpie (or dial) → ~/.config/moepie,
// ~/.cache/magpie (or dial) → ~/.cache/moepie, and on Windows legacy
// %LOCALAPPDATA%\magpie → %LOCALAPPDATA%\moepie\cache plus legacy
// %APPDATA%\<moepie.exe|magpie.exe|<exe>> WebView2 profiles →
// %LOCALAPPDATA%\moepie\webview2. It copies rather than moves so older
// installs keep working, and only fills destinations that do not exist yet.
// A portable moepie has only its own data folder and copies nothing in.
func Migrate() {
	if Portable() != "" {
		return
	}
	exe, _ := os.Executable()
	migrateOn(runtime.GOOS, exe)
}

func migrateOn(goos, exe string) {
	if Portable() != "" {
		return
	}
	cfgDir := Dir()
	cfgRoot := filepath.Dir(cfgDir)
	for _, legacy := range []string{"magpie", "dial"} {
		copyTreeSkip(filepath.Join(cfgRoot, legacy), cfgDir, nil)
	}

	cacheDir := appdir.InstalledCache()
	cacheRoot := appdir.Getenv("XDG_CACHE_HOME")
	if cacheRoot == "" {
		home, _ := os.UserHomeDir()
		cacheRoot = filepath.Join(home, ".cache")
	}
	skipInstallCache := func(rel string) bool {
		return rel == filepath.Join("bun", "install-cache")
	}
	for _, legacy := range []string{"magpie", "dial"} {
		copyTreeSkip(filepath.Join(cacheRoot, legacy), cacheDir, skipInstallCache)
	}

	if goos != "windows" {
		return
	}

	local := appdir.Getenv("LOCALAPPDATA")
	if local == "" {
		if home, err := appdir.Home(); err == nil {
			local = filepath.Join(home, "AppData", "Local")
		}
	}
	if local != "" {
		dstSys := filepath.Join(local, appdir.AppName, "cache")
		copyTreeSkip(filepath.Join(local, "magpie"), dstSys, func(rel string) bool {
			return rel == "logs" || rel == filepath.Join("bun", "install-cache")
		})
		dstWeb := filepath.Join(local, appdir.AppName, "webview2")
		if appData := appdir.Getenv("APPDATA"); appData != "" {
			var candidates []string
			for _, name := range []string{"moepie.exe", "magpie.exe", filepath.Base(exe)} {
				if name == "" || name == "." || name == string(filepath.Separator) {
					continue
				}
				if !slices.ContainsFunc(candidates, func(s string) bool { return strings.EqualFold(s, name) }) {
					candidates = append(candidates, name)
				}
			}
			for _, name := range candidates {
				src := filepath.Join(appData, name)
				if fi, err := os.Stat(filepath.Join(src, "EBWebView")); err == nil && fi.IsDir() {
					copyTreeSkip(src, dstWeb, func(rel string) bool {
						return slices.Contains(webMigrateSkip, filepath.Base(rel))
					})
					break
				}
			}
		}
	}
}

// copyTreeSkip copies src into dst, files and modes alike, when src exists
// and dst does not. Entries matched by skip (receiving the path relative to
// src) are omitted; directories matched by skip are not descended into.
// Errors are not reported: the worst case is a fresh start.
func copyTreeSkip(src, dst string, skip func(rel string) bool) {
	if filepath.Clean(src) == filepath.Clean(dst) {
		return
	}
	if _, err := os.Stat(dst); err == nil {
		return
	}
	if fi, err := os.Stat(src); err != nil || !fi.IsDir() {
		return
	}
	_ = filepath.WalkDir(src, func(p string, d os.DirEntry, err error) error {
		if err != nil {
			return nil
		}
		rel, _ := filepath.Rel(src, p)
		if rel != "." && skip != nil && skip(rel) {
			if d.IsDir() {
				return filepath.SkipDir
			}
			return nil
		}
		out := filepath.Join(dst, rel)
		info, err := d.Info()
		if err != nil {
			return nil
		}
		if d.IsDir() {
			_ = os.MkdirAll(out, info.Mode().Perm())
			return nil
		}
		if !d.Type().IsRegular() {
			return nil
		}
		in, err := os.Open(p)
		if err != nil {
			return nil
		}
		defer in.Close()
		f, err := os.OpenFile(out, os.O_CREATE|os.O_WRONLY|os.O_TRUNC, info.Mode().Perm())
		if err != nil {
			return nil
		}
		defer f.Close()
		_, _ = io.Copy(f, in)
		return nil
	})
}
