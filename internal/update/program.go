package update

import (
	"log"

	"github.com/yetone/magpie/internal/appdir"
)

// KeepProgram has only the user change the running magpie, on Windows,
// where another drive lets every account of the computer (appdir).
func KeepProgram() {
	exe, err := Executable()
	if err != nil {
		return
	}
	if err := appdir.KeepProgram(exe, false); err != nil {
		log.Println("magpie's own program:", err)
	}
}
