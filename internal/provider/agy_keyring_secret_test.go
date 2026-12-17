//go:build linux

package provider

import (
	"bufio"
	"context"
	"errors"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/godbus/dbus/v5"
)

func TestAntigravitySwitchUsesAgySecretCollection(t *testing.T) {
	const (
		root     = "/org/freedesktop/secrets"
		session  = "/org/freedesktop/secrets/session/test"
		login    = "/org/freedesktop/secrets/collection/login"
		fallback = "/org/freedesktop/secrets/aliases/default"
	)

	// go-keyring caches dbus.SessionBus() per process, so share one isolated
	// bus across subtests and swap the mock Secret Service state per case.
	conn := agyTestSecretBus(t)
	var (
		mu          sync.Mutex
		exported    []dbus.ObjectPath
		values      map[dbus.ObjectPath]string
		lockedLogin bool
	)
	export := func(path dbus.ObjectPath, iface string, methods map[string]any) {
		t.Helper()
		if err := conn.ExportMethodTable(methods, path, iface); err != nil {
			t.Fatal(err)
		}
	}
	export(root, "org.freedesktop.DBus.Properties", map[string]any{
		"Get": func(iface, name string) (dbus.Variant, *dbus.Error) {
			mu.Lock()
			defer mu.Unlock()
			return dbus.MakeVariant(exported), nil
		},
	})
	export(root, "org.freedesktop.Secret.Service", map[string]any{
		"OpenSession": func(algorithm string, input dbus.Variant) (dbus.Variant, dbus.ObjectPath, *dbus.Error) {
			return dbus.MakeVariant(""), session, nil
		},
		"Unlock": func(paths []dbus.ObjectPath) ([]dbus.ObjectPath, dbus.ObjectPath, *dbus.Error) {
			mu.Lock()
			locked := lockedLogin
			mu.Unlock()
			if locked && len(paths) == 1 && paths[0] == login {
				return nil, "/", dbus.MakeFailedError(errors.New("test keyring locked"))
			}
			return paths, "/", nil
		},
	})
	export(session, "org.freedesktop.Secret.Session", map[string]any{
		"Close": func() *dbus.Error { return nil },
	})
	for _, collection := range []dbus.ObjectPath{login, fallback} {
		item := collection + "/1"
		export(collection, "org.freedesktop.Secret.Collection", map[string]any{
			"SearchItems": func(attributes map[string]string) ([]dbus.ObjectPath, *dbus.Error) {
				mu.Lock()
				defer mu.Unlock()
				if values[collection] == "" || attributes["username"] != agyKeyUser {
					return nil, nil
				}
				return []dbus.ObjectPath{item}, nil
			},
			"CreateItem": func(properties map[string]dbus.Variant, secret agyTestSecret, replace bool) (dbus.ObjectPath, dbus.ObjectPath, *dbus.Error) {
				mu.Lock()
				defer mu.Unlock()
				values[collection] = string(secret.Value)
				return item, "/", nil
			},
		})
		export(item, "org.freedesktop.Secret.Item", map[string]any{
			"GetSecret": func(session dbus.ObjectPath) (agyTestSecret, *dbus.Error) {
				mu.Lock()
				defer mu.Unlock()
				return agyTestSecret{Session: session, Value: []byte(values[collection]), ContentType: "text/plain"}, nil
			},
		})
	}

	for _, tc := range []struct {
		name        string
		noLogin     bool
		emptyLogin  bool
		lockedLogin bool
	}{
		{name: "both collections"},
		{name: "no login collection", noLogin: true},
		{name: "empty login collection", emptyLogin: true},
		{name: "locked login collection", lockedLogin: true},
	} {
		t.Run(tc.name, func(t *testing.T) {
			agyWorld(t)
			agyKeyringHere = agySystemKeyring
			usesFile := agyLinuxUsesFile
			agyLinuxUsesFile = func() bool { return false }
			t.Cleanup(func() { agyLinuxUsesFile = usesFile })

			old := agyValue("a@x.com", "ra", "acc-a", time.Now().Add(time.Hour))
			savedInDefault := agyValue("b@x.com", "rb", "old-b", time.Now().Add(time.Hour))
			if tc.noLogin {
				savedInDefault = old
			}
			target := dbus.ObjectPath(fallback)
			mu.Lock()
			lockedLogin = tc.lockedLogin
			values = map[dbus.ObjectPath]string{fallback: savedInDefault}
			exported = []dbus.ObjectPath{"/org/freedesktop/secrets/collection/Default_keyring"}
			if !tc.noLogin {
				exported = append(exported, login)
				target = login
				if !tc.emptyLogin {
					values[login] = old
				}
			}
			mu.Unlock()

			// Stand in for the old secret-tool global lookup so reverting the
			// fix reproduces the bug without touching the host keyring.
			bin := t.TempDir()
			script := "#!/bin/sh\n[ \"$1\" = lookup ] || exit 2\nprintf '%s\\n' '" + savedInDefault + "'\n"
			if err := os.WriteFile(filepath.Join(bin, "secret-tool"), []byte(script), 0700); err != nil {
				t.Fatal(err)
			}
			t.Setenv("PATH", bin+string(os.PathListSeparator)+os.Getenv("PATH"))

			err := SwitchAgyLogin("b@x.com")
			mu.Lock()
			defer mu.Unlock()
			if tc.lockedLogin {
				if err == nil || !strings.Contains(err.Error(), "test keyring locked") || values[login] != old || values[fallback] != savedInDefault {
					t.Fatalf("locked login collection: want refusal with both credentials intact, got %v", err)
				}
				return
			}
			if err != nil {
				t.Fatal(err)
			}
			switched, err := agyParse(values[target])
			if err != nil || switched.Email != "b@x.com" || switched.accessToken() != "fresh-rb" {
				t.Fatalf("switch reported success without updating agy's collection (email %q, parse error %v)", switched.Email, err)
			}
			if target == login && values[fallback] != savedInDefault {
				t.Fatal("switch also changed the separate default collection")
			}
		})
	}
}

type agyTestSecret struct {
	Session     dbus.ObjectPath
	Parameters  []byte
	Value       []byte
	ContentType string
}

func agyTestSecretBus(t *testing.T) *dbus.Conn {
	t.Helper()
	bin, err := exec.LookPath("dbus-daemon")
	if err != nil {
		t.Skip("dbus-daemon is required for the isolated Secret Service")
	}
	cmd := exec.Command(bin, "--session", "--nofork", "--print-address=1")
	out, err := cmd.StdoutPipe()
	if err != nil {
		t.Fatal(err)
	}
	if err := cmd.Start(); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { cmd.Process.Kill(); cmd.Wait() })
	address := bufio.NewScanner(out)
	if !address.Scan() {
		t.Fatalf("no private bus address: %v", address.Err())
	}
	t.Setenv("DBUS_SESSION_BUS_ADDRESS", address.Text())
	conn, err := dbus.ConnectSessionBus()
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { conn.Close() })
	reply, err := conn.RequestName("org.freedesktop.secrets", dbus.NameFlagDoNotQueue)
	if err != nil || reply != dbus.RequestNameReplyPrimaryOwner {
		t.Fatalf("claim private Secret Service: %v %v", reply, err)
	}
	return conn
}

func TestAgySecretKeyringTimeoutCancelAndBusy(t *testing.T) {
	oldGet := agySecretGet
	t.Cleanup(func() { agySecretGet = oldGet })

	unblock := make(chan struct{})
	started := make(chan struct{}, 1)
	agySecretGet = func(_, _ string) (string, error) {
		started <- struct{}{}
		<-unblock
		return "", nil
	}

	kr := agySecretKeyring{user: agyKeyUser}
	ctx, cancel := context.WithTimeout(context.Background(), 80*time.Millisecond)
	defer cancel()

	start := time.Now()
	_, err := kr.Read(ctx)
	if !errors.Is(err, errSecretServiceTimeout) {
		t.Fatalf("timed-out Read err = %v, want errSecretServiceTimeout", err)
	}
	if elapsed := time.Since(start); elapsed > time.Second {
		t.Fatalf("timed-out Read took %v", elapsed)
	}
	<-started

	// While the earlier call is still stuck in the background, a new Read must
	// fail fast with errSecretServiceBusy instead of piling up goroutines.
	if _, err := kr.Read(context.Background()); !errors.Is(err, errSecretServiceBusy) {
		t.Fatalf("concurrent Read err = %v, want errSecretServiceBusy", err)
	}

	close(unblock)
	waitForCondition(t, 2*time.Second, func() bool {
		return !agySecretInFlight.Load()
	}, "in-flight secret op to clear")
}

func TestAgyLinuxFallsBackToFileWithoutSecretService(t *testing.T) {
	home := signIn(t)
	oldUsesFile, oldAvail := agyLinuxUsesFile, agySecretServiceAvailable
	agyLinuxUsesFile = func() bool { return false }
	agySecretServiceAvailable = func() bool { return false }
	t.Cleanup(func() {
		agyLinuxUsesFile, agySecretServiceAvailable = oldUsesFile, oldAvail
	})

	kr, err := agySystemKeyring()
	if err != nil {
		t.Fatalf("agySystemKeyring: %v", err)
	}
	if kr != agyKeyring(agyFileSlots(home)) {
		t.Fatalf("got %+v, want agy's files when the Secret Service is unavailable", kr)
	}
}

func TestAgySecretKeyringNamesItsEntry(t *testing.T) {
	oldGet, oldSet := agySecretGet, agySecretSet
	t.Cleanup(func() { agySecretGet, agySecretSet = oldGet, oldSet })
	var asked []string
	agySecretGet = func(service, user string) (string, error) { asked = append(asked, service+"/"+user); return "{}", nil }
	agySecretSet = func(service, user, _ string) error { asked = append(asked, service+"/"+user); return nil }
	kr, err := agySystemEntry("linux", agyKeyUnified)
	if err != nil {
		t.Fatal(err)
	}
	_, rerr := kr.Read(context.Background())
	if err := errors.Join(rerr, kr.Write(context.Background(), "{}")); err != nil || strings.Join(asked, " ") != "gemini/antigravity-unified gemini/antigravity-unified" {
		t.Fatalf("asked for %v (%v)", asked, err)
	}
}
