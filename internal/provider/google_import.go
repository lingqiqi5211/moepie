package provider

// Google accounts brought in from another tool's export rather than signed
// in again: Antigravity Cockpit (jlcodes99/vscode-antigravity-cockpit) and
// Antigravity Manager export [{email, refresh_token}], Antigravity Manager
// keeps each account as {email, token: {refresh_token, project_id, …}},
// CLIProxyAPI as {type: "antigravity", email, refresh_token, project_id, …},
// and Cockpit also takes bare refresh tokens, one a line. An export may
// omit which Antigravity client issued its refresh token. Try the older
// client first in that case. Only a 401 client refusal leads to a retry
// with agy. Tokens are never logged or sent back.
//
// agy's own keyring value ({"token":{access_token, refresh_token, expiry,
// …}, "id_token_email", …}), one or an array, is read too. One from before
// agy 1.5.30 is Antigravity's client's, and imported as any refresh token.
// A unified one ("unified": true) is renewed through the locally installed
// `agy` CLI (agyRefreshUnified, verified via userinfo) and kept as the
// account's unified sign-in (agy_unified.go), for switches to put in agy's
// unified entry. An account magpie has keeps the sign-in it serves on; one
// it hasn't is added, serving on this one (without `agy` installed, a live
// access token verified by userinfo can still be attached to an existing
// account).

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"net/url"
	"strings"
	"sync"
	"time"

	"github.com/yetone/magpie/internal/settings"
)

// ImportedAccount is what became of one account in an import.
type ImportedAccount struct {
	// User is the account's email, or "#n" (its place in the file) when
	// the file doesn't say and Google wasn't asked or didn't answer.
	User string `json:"user"`
	// Status: "added", "updated" (in magpie already, now with this
	// sign-in), "exists" (in magpie already with this very sign-in),
	// "failed".
	Status string `json:"status"`
	Plan   string `json:"plan,omitempty"`
	Error  string `json:"error,omitempty"`
	// File is the place (from 1) of a file, among several imported at
	// once, that held no account to read: User is empty then, and Error
	// says why. A file that can't be read is said so, never passed over.
	File int `json:"file,omitempty"`
}

// googleImport is one account read from an export.
type googleImport struct {
	n                            int // its place in the file(s), from 1
	email, refreshToken, project string
	err                          string // why it can't be imported, found reading it
	file                         int    // a file that held no account (ImportedAccount.File)
	unified                      string // agy's unified sign-in, as JSON, when it is one
}

// maxGoogleImport caps the accounts one import takes.
const maxGoogleImport = 200

// parseGoogleImport reads the accounts in an export: a JSON array or
// object in any of the shapes above, or refresh tokens one a line. agent
// is the app they are for; an entry another app's sign-in is refused.
func parseGoogleImport(agent, data string) ([]googleImport, error) {
	s := strings.TrimSpace(strings.TrimPrefix(data, "\xef\xbb\xbf")) // a BOM
	if s == "" {
		return nil, errors.New("nothing to import")
	}
	var out []googleImport
	add := func(e googleImport) {
		e.n = len(out) + 1
		out = append(out, e)
	}
	if s[0] == '[' || s[0] == '{' {
		var v any
		if err := json.Unmarshal([]byte(s), &v); err != nil {
			return nil, fmt.Errorf("not valid JSON: %v", err)
		}
		var walk func(v any)
		walk = func(v any) {
			switch x := v.(type) {
			case []any:
				for _, it := range x {
					walk(it)
				}
			case map[string]any:
				// Antigravity Manager's export response: {accounts: [...]}
				if as, ok := x["accounts"].([]any); ok && jsonStr(x, "refresh_token", "refreshToken") == "" {
					walk(as)
					return
				}
				add(googleEntry(agent, x))
			case string:
				add(googleImport{refreshToken: strings.TrimSpace(x)})
			default:
				add(googleImport{err: "not an account"})
			}
		}
		walk(v)
	} else {
		for _, line := range strings.Split(s, "\n") {
			line = strings.TrimSpace(line)
			if line == "" || strings.HasPrefix(line, "#") {
				continue
			}
			if strings.ContainsAny(line, " \t") || looksLikeAddress(line) {
				add(googleImport{err: "not a refresh token"})
				continue
			}
			add(googleImport{refreshToken: line})
		}
	}
	if len(out) == 0 {
		return nil, errors.New("no accounts in it")
	}
	if len(out) > maxGoogleImport {
		return nil, fmt.Errorf("%d accounts in it; at most %d at a time", len(out), maxGoogleImport)
	}
	// the same account twice is imported once
	seenTok, seenUser := map[string]bool{}, map[string]bool{}
	for i := range out {
		e := &out[i]
		if e.err != "" {
			continue
		}
		if e.refreshToken == "" {
			e.err = "no refresh_token in it"
			continue
		}
		u := strings.ToLower(e.email)
		if e.unified != "" && u != "" {
			u = "unified:" + u // beside the same account's sign-in from before
		}
		if seenTok[e.refreshToken] || (u != "" && seenUser[u]) {
			e.err = "in the file twice"
			continue
		}
		seenTok[e.refreshToken] = true
		if u != "" {
			seenUser[u] = true
		}
	}
	return out, nil
}

// googleEntry reads one account object.
func googleEntry(agent string, x map[string]any) googleImport {
	e := googleImport{
		email:        jsonStr(x, "email"),
		refreshToken: jsonStr(x, "refresh_token", "refreshToken"),
		project:      jsonStr(x, "project_id", "projectId", "project"),
	}
	// agy's keyring value names its account so
	if e.email == "" {
		e.email = firstNonEmpty(jsonStr(x, "id_token_email"), claimString(jwtClaims(jsonStr(x, "id_token")), "email"))
	}
	// Antigravity Manager's account file keeps the sign-in under token
	if tok, ok := x["token"].(map[string]any); ok {
		if e.refreshToken == "" {
			e.refreshToken = jsonStr(tok, "refresh_token", "refreshToken")
		}
		if e.email == "" {
			e.email = jsonStr(tok, "email")
		}
		if e.project == "" {
			e.project = jsonStr(tok, "project_id", "projectId")
		}
	}
	if u, _ := x["unified"].(bool); u {
		if _, ok := x["token"].(map[string]any); ok {
			b, _ := json.Marshal(x)
			e.unified = string(b)
		} else if e.refreshToken != "" {
			e.unified, _ = agyUnifiedPayload(e.email, "", googleAuth{RefreshToken: e.refreshToken})
		}
	}
	// CLIProxyAPI names the app its auth file is for
	if typ := strings.ToLower(jsonStr(x, "type")); typ != "" && typ != agent {
		app, _ := googleAppOf(agent)
		e.err = fmt.Sprintf("a %s sign-in, not %s's", jsonStr(x, "type"), app.name)
	}
	return e
}

// jsonStr is the first of keys that x has as a non-empty string.
func jsonStr(x map[string]any, keys ...string) string {
	for _, k := range keys {
		if s, ok := x[k].(string); ok && strings.TrimSpace(s) != "" {
			return strings.TrimSpace(s)
		}
	}
	return ""
}

// ImportGoogleAccounts brings in the accounts in exports from other tools
// (see above), each file's text one element of files, and says what
// became of each.
func ImportGoogleAccounts(ctx context.Context, agent string, files []string) ([]ImportedAccount, error) {
	if settings.AccountDiscoveryOff() {
		return nil, errAccountDiscoveryOff
	}
	app, ok := googleAppOf(agent)
	if !ok || agent != "antigravity" {
		return nil, fmt.Errorf("accounts can't be imported for %s", agent)
	}
	var all []googleImport
	for i, f := range files {
		es, err := parseGoogleImport(agent, f)
		if err != nil {
			if len(files) == 1 {
				return nil, err
			}
			// one file of several that holds none: said, not passed over
			all = append(all, googleImport{file: i + 1, err: err.Error()})
			continue
		}
		all = append(all, es...)
	}
	if len(all) == 0 {
		return nil, errors.New("no accounts in these files")
	}
	if len(all) > maxGoogleImport {
		return nil, fmt.Errorf("%d accounts; at most %d at a time", len(all), maxGoogleImport)
	}
	// what magpie has already: refresh token and user of each account
	haveTok, haveUser := map[string]string{}, map[string]string{}
	loginsMu.Lock()
	for _, l := range readLogins() {
		if l.Agent != agent {
			continue
		}
		var a googleAuth
		_ = json.Unmarshal(l.Auth, &a)
		haveUser[strings.ToLower(l.User)] = a.RefreshToken
		if a.RefreshToken != "" {
			haveTok[a.RefreshToken] = l.User
		}
	}
	loginsMu.Unlock()

	out := make([]ImportedAccount, len(all))
	var wg sync.WaitGroup
	sem := make(chan struct{}, 4)
	for i, e := range all {
		name := e.email
		if name == "" && e.file == 0 {
			name = fmt.Sprintf("#%d", i+1)
		}
		switch {
		case e.err != "":
			out[i] = ImportedAccount{User: name, File: e.file, Status: "failed", Error: e.err}
			continue
		case e.unified != "":
			// renewed through its own client below, never matched by token
		case haveTok[e.refreshToken] != "":
			out[i] = ImportedAccount{User: haveTok[e.refreshToken], Status: "exists"}
			continue
		}
		wg.Add(1)
		go func() {
			defer wg.Done()
			sem <- struct{}{}
			defer func() { <-sem }()
			c, cancel := context.WithTimeout(ctx, 45*time.Second)
			defer cancel()
			if e.unified != "" {
				out[i] = importAgyUnified(c, e, name)
				return
			}
			out[i] = importGoogleAccount(c, app, e, name, haveUser)
		}()
	}
	wg.Wait()
	for _, r := range out {
		if r.Status == "added" || r.Status == "updated" {
			// an import brings back an account removed from magpie, as
			// signing in does
			_ = ShowAccount(agent)
			break
		}
	}
	return out, nil
}

// importGoogleAccount checks one account as a sign-in is finished and
// keeps it.
func importGoogleAccount(ctx context.Context, app googleApp, e googleImport, name string, haveUser map[string]string) ImportedAccount {
	fail := func(msg string) ImportedAccount {
		return ImportedAccount{User: name, Status: "failed", Error: msg}
	}
	form := url.Values{"grant_type": {"refresh_token"}, "refresh_token": {e.refreshToken},
		"client_id": {app.clientID}, "client_secret": {app.clientSecret}}.Encode()
	var tok struct {
		AccessToken string `json:"access_token"`
		ExpiresIn   int64  `json:"expires_in"`
	}
	if err := postToken(ctx, googleTokenURL, "application/x-www-form-urlencoded", []byte(form), &tok); err != nil {
		var refused *tokenRefused
		if errors.As(err, &refused) && refused.status == http.StatusUnauthorized &&
			(strings.EqualFold(refused.msg, "Unauthorized") || strings.EqualFold(refused.msg, "unauthorized_client")) {
			// The legacy client cannot renew a unified refresh token. Let agy
			// discover its owner, then check it against Google and the export.
			e.unified, err = agyUnifiedPayload("", "", googleAuth{RefreshToken: e.refreshToken})
			if err != nil {
				return fail(err.Error())
			}
			return importAgyUnified(ctx, e, name)
		}
		msg := err.Error()
		if errors.As(err, &refused) && refused.status == http.StatusBadRequest && !strings.Contains(msg, "revoked") {
			// Google says only "Bad Request" for a token it doesn't know
			msg += " — it has expired or been revoked, or isn't a refresh token"
		}
		return fail("Google didn't take the refresh token: " + msg)
	}
	if tok.AccessToken == "" {
		return fail("Google sent back no token")
	}
	g := googleAccount{app: app, auth: googleAuth{AccessToken: tok.AccessToken, RefreshToken: e.refreshToken,
		Expiry: time.Now().Add(time.Duration(tok.ExpiresIn) * time.Second).UnixMilli()}}
	who, err := googleWho(ctx, tok.AccessToken)
	switch {
	case err == nil:
		g.user = who
	case e.email != "":
		g.user = e.email // the file says, and the token works
	default:
		return fail(err.Error())
	}
	status := "added"
	if old, ok := haveUser[strings.ToLower(g.user)]; ok {
		if old == e.refreshToken {
			return ImportedAccount{User: g.user, Status: "exists"}
		}
		status = "updated"
	}
	// its project and plan found as a sign-in finds them; the file's
	// project is kept when Code Assist won't say
	plan := ""
	if p, err := g.project(ctx); err == nil {
		g.auth.Project, plan = p.id, p.plan
	} else if e.project != "" {
		g.auth.Project = e.project
	}
	if err := addGoogleLogin(app.agent, g.user, plan, g.auth); err != nil {
		return fail(err.Error())
	}
	googleState.Lock()
	googleState.tokens[e.refreshToken] = g.auth
	googleState.Unlock()
	return ImportedAccount{User: g.user, Status: status, Plan: plan}
}

// importAgyUnified checks a unified sign-in of agy's by renewing it through
// the local agy CLI and verifying the renewed account against Google
// userinfo. Without agy, a live access token verified by userinfo can
// still be attached to an existing account.
func importAgyUnified(ctx context.Context, e googleImport, name string) ImportedAccount {
	fail := func(msg string) ImportedAccount {
		return ImportedAccount{User: name, Status: "failed", Error: msg}
	}
	s, err := agyParse(e.unified)
	if err != nil || !agyUnified(e.unified) || s.refreshToken() == "" {
		return fail("no unified refresh token in this sign-in")
	}
	if s.Email != "" && e.email != "" && !strings.EqualFold(s.Email, e.email) {
		return fail("the export names two different accounts")
	}
	refreshed, err := agyRefreshUnified(ctx, e.unified)
	if err != nil {
		if errors.Is(err, errNoAgyCLI) {
			// Without agy CLI, verify the live access token directly if it
			// belongs to an account magpie already holds.
			if s.accessToken() == "" || s.Email == "" {
				return fail("install the agy CLI to renew and import unified Antigravity sign-ins")
			}
			who, werr := googleWho(ctx, s.accessToken())
			if werr != nil {
				return fail("install the agy CLI to renew and import unified Antigravity sign-ins (" + werr.Error() + ")")
			}
			if !strings.EqualFold(who, s.Email) {
				return fail(fmt.Sprintf("this sign-in is %s's, not %s's", who, s.Email))
			}
			owner := agyUnifiedOwner(s.Email)
			if owner == "" {
				return fail("install the agy CLI to import a unified-only Antigravity account, or sign this account in with magpie first")
			}
			user, status, serr := setAgyUnified(e.unified)
			if serr != nil {
				return fail(serr.Error())
			}
			return ImportedAccount{User: user, Status: status}
		}
		return fail("Google didn't renew this sign-in: " + err.Error())
	}
	fresh, ok := agyUnifiedOf(refreshed)
	if !ok || fresh.accessToken() == "" {
		return fail("agy didn't return a valid unified sign-in")
	}
	who, werr := googleWho(ctx, fresh.accessToken())
	if werr != nil {
		return fail(werr.Error())
	}
	for _, email := range []string{e.email, s.Email, fresh.Email} {
		if email != "" && !strings.EqualFold(who, email) {
			return fail(fmt.Sprintf("this sign-in is %s's, not %s's", who, email))
		}
	}
	var was agyUnifiedJSON
	_ = json.Unmarshal([]byte(refreshed), &was)
	expMs := int64(0)
	if exp := fresh.expiry(); !exp.IsZero() {
		expMs = exp.UnixMilli()
	}
	auth := googleAuth{
		AccessToken: fresh.accessToken(), RefreshToken: fresh.refreshToken(),
		Expiry: expMs, Client: agyClientUnified,
	}
	owner := agyUnifiedOwner(who)
	status, plan := "added", was.Tier
	if owner != "" {
		who, status = owner, "updated"
		if sameAgySignIn(agyUnifiedSaved(owner), refreshed) {
			status = "exists"
		}
	}
	if err := addAgyUnifiedLogin(who, plan, auth, refreshed); err != nil {
		return fail(err.Error())
	}
	googleState.Lock()
	googleState.tokens[auth.RefreshToken] = auth
	googleState.Unlock()
	r := ImportedAccount{User: who, Status: status}
	if status == "added" {
		r.Plan = plan
	}
	return r
}
