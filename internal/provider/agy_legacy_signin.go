package provider

// TEMPORARY: the choice to sign Antigravity accounts in for agy 1.5.29 and
// older too. magpie delegates Antigravity sign-ins to the local `agy` CLI
// (agy_cli_signin.go), which writes unified sign-ins those older agy
// versions don't read; with this on, each sign-in runs Antigravity's older
// OAuth client first and chains `agy login` after it (signInFlow.agyUnifiedNext),
// so a switch writes both entries. Off by default; to be removed with those
// agy versions: this file, legacyToo/legacyStep/agyUnifiedNext in signin.go,
// and the window's checkbox (gui: agyLegacy, app.js's TEMPORARY block).

import (
	"errors"
	"io/fs"
	"os"
	"path/filepath"

	"github.com/yetone/magpie/internal/settings"
)

// agyLegacySignInPath is where the choice is kept: there for on.
func agyLegacySignInPath() string { return filepath.Join(settings.Dir(), "agy-legacy-signin") }

// AgyLegacySignIn says Antigravity sign-ins also sign in on Antigravity's
// own OAuth client, for agy 1.5.29 and older (temporary).
func AgyLegacySignIn() bool {
	_, err := os.Stat(agyLegacySignInPath())
	return err == nil
}

// SetAgyLegacySignIn keeps the choice for the next sign-ins (temporary).
func SetAgyLegacySignIn(on bool) error {
	if !on {
		if err := os.Remove(agyLegacySignInPath()); err != nil && !errors.Is(err, fs.ErrNotExist) {
			return err
		}
		return nil
	}
	return writePrivate(agyLegacySignInPath(), nil)
}
