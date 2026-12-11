//go:build linux

package provider

import (
	"errors"

	"github.com/zalando/go-keyring"
)

// agySecretKeyring uses go-keyring directly so Linux reads and writes the
// exact Secret Service collection agy uses (login when present, else default).
type agySecretKeyring struct{}

func newAgySecretService() (agyKeyring, error) {
	return agySecretKeyring{}, nil
}

func (agySecretKeyring) Where() string { return "the Secret Service" }

func (agySecretKeyring) Read() (string, error) {
	v, err := keyring.Get(agyKeyService, agyKeyUser)
	if errors.Is(err, keyring.ErrNotFound) {
		return "", errAgyNoEntry
	}
	if err != nil {
		return "", err
	}
	v = agyDecode(v)
	if v == "" {
		return "", errors.New("agy's Secret Service item is empty")
	}
	return v, nil
}

func (agySecretKeyring) Write(value string) error {
	return keyring.Set(agyKeyService, agyKeyUser, value)
}
