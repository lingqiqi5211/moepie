//go:build !linux

package provider

import (
	"fmt"
	"runtime"
)

func newAgySecretService(string) (agyKeyring, error) {
	return nil, fmt.Errorf("magpie doesn't use the Secret Service on %s", runtime.GOOS)
}
