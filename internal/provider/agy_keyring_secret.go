//go:build linux

package provider

import (
	"context"
	"errors"
	"fmt"
	"slices"
	"sync/atomic"
	"time"

	"github.com/godbus/dbus/v5"
	"github.com/zalando/go-keyring"
)

const agySecretBusName = "org.freedesktop.secrets"

var (
	errSecretServiceBusy    = errors.New("the Secret Service is still waiting on an earlier unlock prompt")
	errSecretServiceTimeout = errors.New("the Secret Service didn't answer in time")

	// Seams for testing timeout, cancellation, and D-Bus availability.
	agySecretGet              = keyring.Get
	agySecretSet              = keyring.Set
	agySecretServiceAvailable = detectAgySecretService
	agySecretInFlight         atomic.Bool
)

// detectAgySecretService reports whether org.freedesktop.secrets is owned or
// activatable on the current D-Bus session bus. Headless systemd user sessions
// or minimal window managers often set DBUS_SESSION_BUS_ADDRESS without running
// any keyring daemon; in that case agy itself falls back to its token file.
func detectAgySecretService() bool {
	conn, err := dbus.SessionBus()
	if err != nil {
		return false
	}
	ctx, cancel := context.WithTimeout(context.Background(), 2*time.Second)
	defer cancel()
	bus := conn.BusObject()
	var owned bool
	if err := bus.CallWithContext(ctx, "org.freedesktop.DBus.NameHasOwner", 0, agySecretBusName).Store(&owned); err == nil && owned {
		return true
	}
	var activatable []string
	if err := bus.CallWithContext(ctx, "org.freedesktop.DBus.ListActivatableNames", 0).Store(&activatable); err == nil {
		return slices.Contains(activatable, agySecretBusName)
	}
	return false
}

// agySecretKeyring uses go-keyring directly so Linux reads and writes the
// exact Secret Service collection agy uses (login when present, else default).
type agySecretKeyring struct{}

func newAgySecretService(home string) (agyKeyring, error) {
	if !agySecretServiceAvailable() {
		return agyFileStore{path: agyTokenFile(home)}, nil
	}
	return agySecretKeyring{}, nil
}

func (agySecretKeyring) Where() string { return "the Secret Service" }

// agyRunSecretOp runs a blocking go-keyring D-Bus call bounded by ctx so an
// unanswered unlock prompt never hangs stopAgyGuard or HTTP handlers forever.
// If an earlier timed-out call is still stuck in the background, new callers
// fail fast with errSecretServiceBusy instead of piling up goroutines.
func agyRunSecretOp[T any](ctx context.Context, fn func() (T, error)) (T, error) {
	var zero T
	if err := ctx.Err(); err != nil {
		return zero, err
	}
	if !agySecretInFlight.CompareAndSwap(false, true) {
		return zero, errSecretServiceBusy
	}
	if _, ok := ctx.Deadline(); !ok {
		var cancel context.CancelFunc
		ctx, cancel = context.WithTimeout(ctx, agyKeyWait)
		defer cancel()
	}
	type result struct {
		val T
		err error
	}
	ch := make(chan result, 1)
	go func() {
		defer agySecretInFlight.Store(false)
		v, err := fn()
		ch <- result{val: v, err: err}
	}()
	select {
	case r := <-ch:
		return r.val, r.err
	case <-ctx.Done():
		if errors.Is(ctx.Err(), context.Canceled) {
			return zero, context.Canceled
		}
		return zero, fmt.Errorf("%w (%v)", errSecretServiceTimeout, ctx.Err())
	}
}

func (agySecretKeyring) Read(ctx context.Context) (string, error) {
	v, err := agyRunSecretOp(ctx, func() (string, error) {
		return agySecretGet(agyKeyService, agyKeyUser)
	})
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

func (agySecretKeyring) Write(ctx context.Context, value string) error {
	_, err := agyRunSecretOp(ctx, func() (struct{}, error) {
		return struct{}{}, agySecretSet(agyKeyService, agyKeyUser, value)
	})
	return err
}
