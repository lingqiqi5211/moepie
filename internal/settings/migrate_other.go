//go:build !windows

package settings

import "os"

func makeLink(target, link string) error {
	return os.Symlink(target, link)
}
