package provider

import (
	"bytes"
	"context"
	_ "embed"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"os/exec"
	"strconv"
	"strings"
	"time"

	"github.com/yetone/magpie/internal/proc"
)

// securityAdd writes secret to the keychain's generic password of service
// and account ("" for whichever the item has), ended after wait, and
// answers what `security` printed, the secret taken out. The command goes
// on `security -i`'s standard input (proc.SecurityLine), never on its
// command line, where any process on the machine reads the secret, a
// sign-in's refresh token among them. A secret that line can't carry
// (over ~4KB, or a control byte) goes another way (securityPutLong).
func securityAdd(wait time.Duration, service, account, secret string) ([]byte, error) {
	ctx, cancel := context.WithTimeout(context.Background(), wait)
	defer cancel()
	line, ok := proc.SecurityLine(securityAddArgs(true, service, account, secret)...)
	if !ok {
		return securityPutLong(ctx, service, account, secret)
	}
	return securityLineRun(ctx, line, secret)
}

// securityAddArgs are `security`'s arguments to add a generic password,
// or with update to write over the one there is.
func securityAddArgs(update bool, service, account, secret string) []string {
	args := []string{"add-generic-password"}
	if update {
		args = append(args, "-U")
	}
	args = append(args, "-s", service)
	if account != "" {
		args = append(args, "-a", account)
	}
	args = append(args, "-w", secret)
	if keychainFile != "" {
		args = append(args, keychainFile)
	}
	return args
}

// securityLineRun runs one line of proc.SecurityLine.
func securityLineRun(ctx context.Context, line, secret string) ([]byte, error) {
	cmd := proc.CommandContext(ctx, "security", "-i")
	cmd.Stdin = strings.NewReader(line)
	return securityOutput(ctx, cmd, true, secret)
}

// securityLineEscape applies the same backslash-escaping as
// proc.SecurityLine to a single argument, without its line-length limit.
func securityLineEscape(a string) string {
	var b strings.Builder
	b.Grow(len(a))
	for j := 0; j < len(a); j++ {
		c := a[j]
		switch {
		case 'a' <= c && c <= 'z', 'A' <= c && c <= 'Z', '0' <= c && c <= '9', strings.IndexByte("_./:,@%+=-", c) >= 0:
		default:
			b.WriteByte('\\')
		}
		b.WriteByte(c)
	}
	return b.String()
}

// redactSecurityText removes raw, proc.SecurityLine-escaped, quoted, and
// hex-encoded forms of secret from `security` output, and scrubs echoed
// `add-generic-password ... -w <arg>` command lines even if truncated.
func redactSecurityText(text, secret string) string {
	if text == "" || secret == "" {
		return text
	}
	quoted := strconv.Quote(secret)
	innerQuoted := quoted[1 : len(quoted)-1]
	hexLower := hex.EncodeToString([]byte(secret))
	for _, form := range []string{
		securityLineEscape(secret),
		quoted,
		innerQuoted,
		hexLower,
		strings.ToUpper(hexLower),
		secret,
	} {
		if form != "" {
			text = strings.ReplaceAll(text, form, "…")
		}
	}
	if strings.Contains(text, "add-generic-password") && strings.Contains(text, " -w ") {
		lines := strings.Split(text, "\n")
		for i, l := range lines {
			if strings.Contains(l, "add-generic-password") {
				if idx := strings.Index(l, " -w "); idx >= 0 {
					lines[i] = l[:idx+4] + "…"
				}
			}
		}
		text = strings.Join(lines, "\n")
	}
	return text
}

// securityOutput runs cmd, a `security` that ctx ends, and answers what it
// printed without secret. `security -i` (byLine) exits 0 whatever its
// command came to, and names a failed one on its standard error; unrelated
// Obj-C/runtime stderr warnings are ignored via agyMacHasSecurityError.
func securityOutput(ctx context.Context, cmd *exec.Cmd, byLine bool, secret string) ([]byte, error) {
	var out, errOut bytes.Buffer
	cmd.Stdout = &out
	cmd.Stderr = &errOut
	err := cmd.Run()
	rawErr := errOut.String()
	if err == nil && byLine && agyMacHasSecurityError(rawErr) {
		msg := strings.TrimSpace(redactSecurityText(rawErr, secret))
		err = errors.New("security -i: " + msg)
	}
	if err != nil && ctx.Err() != nil {
		err = fmt.Errorf("%w (%w)", errKeychainNoAnswer, err)
	}
	printed := []byte(redactSecurityText(out.String()+rawErr, secret))
	return printed, err
}

// keychainLongScript writes a secret over an item's old one through the
// Security framework: what `security add-generic-password -U` itself does,
// without its limit of 4095 bytes a line (proc.SecurityLine, #9894). An
// item's access list lets any program replace its secret and only the ones
// it names read it, and a replaced secret leaves the list as it was. So
// the item still trusts `security`, which Claude Code, Codex and magpie
// read it through, and osascript, which runs this, can't read it.
//
// It is run by osascript because macOS always has it: magpie's command
// line build has no cgo to call the framework with.
//
//go:embed keychain_long.js
var keychainLongScript string

// errSecItemNotFound is the framework's status for no such item.
const errSecItemNotFound = -25300

// keychainFile is the keychain that is written, "" for the user's own; a
// test puts one it made here.
var keychainFile = ""

// securityPutLong writes a secret too long for `security -i`'s line, with
// the script and the secret on osascript's standard input, so it is on no
// command line either.
//
// An item that isn't there yet is made by `security` first, holding {}
// (what a sign-in file with no sign-in in it holds), so its access list is
// the one `security` gives, and then written over.
//
// Where osascript can't run at all (a managed Mac may block it) the
// secret is given to `security` as an argument: a renewed sign-in that
// isn't kept is lost, as its old refresh token no longer works.
func securityPutLong(ctx context.Context, service, account, secret string) ([]byte, error) {
	status, err := keychainReplace(ctx, service, account, secret)
	var addOut []byte
	var addErr error
	if err == nil && status == errSecItemNotFound {
		line, ok := proc.SecurityLine(securityAddArgs(false, service, account, "{}")...)
		if !ok {
			return nil, errors.New("the keychain item's name can't be written")
		}
		// one another app made meanwhile is told by the second try; keep
		// any create failure in case the retry still fails
		addOut, addErr = securityLineRun(ctx, line, "")
		status, err = keychainReplace(ctx, service, account, secret)
	}
	switch {
	case err == nil && status == 0:
		return nil, nil
	case err == nil:
		if addErr != nil {
			return addOut, fmt.Errorf("the keychain refused it (%d; creating item: %w)", status, addErr)
		}
		return nil, fmt.Errorf("the keychain refused it (%d)", status)
	case ctx.Err() != nil:
		return nil, fmt.Errorf("%w (%w)", errKeychainNoAnswer, err)
	}
	out, fbErr := securityOutput(ctx, proc.CommandContext(ctx, "security", securityAddArgs(true, service, account, secret)...), false, secret)
	if fbErr != nil && addErr != nil && ctx.Err() == nil {
		if len(addOut) > 0 {
			safeAddOut := redactSecurityText(string(addOut), secret)
			if len(out) > 0 && out[len(out)-1] != '\n' {
				out = append(out, '\n')
			}
			out = append(out, safeAddOut...)
		}
		fbErr = fmt.Errorf("%w (creating item: %w)", fbErr, addErr)
	}
	return out, fbErr
}

// keychainReplace runs keychainLongScript and answers the framework's
// status, 0 for written; an error means osascript gave none.
func keychainReplace(ctx context.Context, service, account, secret string) (int, error) {
	input := map[string][]byte{ // base64, so every byte is kept
		"service": []byte(service), "account": []byte(account), "secret": []byte(secret),
	}
	if keychainFile != "" {
		input["keychain"] = []byte(keychainFile + "\x00") // a C string
	}
	in, err := json.Marshal(input)
	if err != nil {
		return 0, err
	}
	cmd := proc.CommandContext(ctx, "osascript", "-l", "JavaScript", "-")
	cmd.Stdin = strings.NewReader(strings.Replace(keychainLongScript, "INPUT", string(in), 1))
	out, err := cmd.Output()
	if err != nil {
		// not what it printed: that can quote the script
		return 0, errors.New("osascript failed")
	}
	status, err := strconv.Atoi(strings.TrimSpace(string(out)))
	if err != nil {
		return 0, errors.New("osascript gave no status")
	}
	return status, nil
}
