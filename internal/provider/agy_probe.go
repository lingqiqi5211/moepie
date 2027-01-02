package provider

// On-demand, zero-inference-quota health checking for saved Antigravity
// accounts. Accounts are checked serially with randomized pacing and each
// account's own configured proxy (ViaLogin), reusing valid access tokens
// rather than forcing unnecessary OAuth refreshes.

import (
	"cmp"
	"context"
	"crypto/rand"
	"encoding/binary"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"time"
)

// ActiveRest mirrors an active in-memory gateway rest (e.g. failVerify or
// failRestricted) provided via ActiveRestsVia without creating an import cycle.
type ActiveRest struct {
	Why   string
	By    string
	Until time.Time
	Link  string
	Said  string
}

var activeRestSource struct {
	sync.RWMutex
	f func(agent string) map[string]ActiveRest
}

// ActiveRestsVia registers the gateway's live in-memory rest lookup so
// CheckAntigravityAccounts can see active verify/disabled rests even when they
// are not persisted to rests.json.
func ActiveRestsVia(f func(agent string) map[string]ActiveRest) {
	activeRestSource.Lock()
	activeRestSource.f = f
	activeRestSource.Unlock()
}

// agyCheckSem serializes overlapping CheckAntigravityAccounts calls across
// tabs/requests so concurrent runs never create multi-account bursts.
var agyCheckSem = make(chan struct{}, 1)

// AccountHealth classifies the result of checking one saved account.
type AccountHealth string

const (
	HealthOK                AccountHealth = "ok"
	HealthAuthRevoked       AccountHealth = "auth_revoked"
	HealthVerifyRequired    AccountHealth = "verify_required"
	HealthSuspended         AccountHealth = "suspended"
	HealthInactive          AccountHealth = "account_inactive"
	HealthIneligible        AccountHealth = "ineligible"
	HealthRegionUnsupported AccountHealth = "region_unsupported"
	HealthNoModels          AccountHealth = "no_models"
	HealthQuotaExhausted    AccountHealth = "quota_exhausted"
	HealthLocalError        AccountHealth = "local_error"
	HealthTransient         AccountHealth = "transient_error"
)

// AccountCheck is the structured health verdict for one saved account.
type AccountCheck struct {
	Agent      string        `json:"agent"`
	User       string        `json:"user"`
	Alias      string        `json:"alias,omitempty"`
	Track      string        `json:"track,omitempty"` // unified, legacy, both, unknown
	Active     bool          `json:"active,omitempty"`
	On         bool          `json:"on,omitempty"`
	Status     AccountHealth `json:"status"`
	OK         bool          `json:"ok"`
	ReasonCode string        `json:"reasonCode,omitempty"`
	Message    string        `json:"message,omitempty"`
	VerifyURL  string        `json:"verifyURL,omitempty"`
	Source     string        `json:"source,omitempty"` // local, rest, oauth, agy_cli, aicode, code_assist
	CheckedAt  time.Time     `json:"checkedAt"`
	Millis     int64         `json:"ms,omitempty"`
}

// AccountCheckOptions configures CheckAntigravityAccounts.
type AccountCheckOptions struct {
	// Users limits the check to specific accounts (email or alias); empty checks all.
	Users []string
	// LocalOnly inspects saved credentials and rests.json without network calls.
	LocalOnly bool
	// ForceNetwork still probes the vendor even when local state already marks
	// the account rested or lapsed.
	ForceNetwork bool
	// DelayMin / DelayMax set randomized pacing between consecutive network-probed
	// accounts. Zero values default to 1500ms..3500ms; set negative to disable
	// delay (for tests).
	DelayMin time.Duration
	DelayMax time.Duration
	// OnResult is called after each account finishes checking.
	OnResult func(AccountCheck)
}

type localRestEntry struct {
	Why   string    `json:"why"`
	By    string    `json:"by"`
	Until time.Time `json:"until"`
	Link  string    `json:"link"`
	Agent string    `json:"agent"`
	User  string    `json:"user"`
	Said  string    `json:"said"`
}

func readActiveAntigravityRests(now time.Time) map[string]localRestEntry {
	out := map[string]localRestEntry{}
	path := filepath.Join(filepath.Dir(Path()), "rests.json")
	if b, err := os.ReadFile(path); err == nil {
		var saved map[string]localRestEntry
		if json.Unmarshal(b, &saved) == nil {
			for _, r := range saved {
				if !strings.EqualFold(r.Agent, "antigravity") || r.User == "" {
					continue
				}
				if !r.Until.IsZero() && !r.Until.After(now) {
					continue
				}
				key := strings.ToLower(strings.TrimSpace(r.User))
				prev, exists := out[key]
				if !exists || (r.By == "disabled" && prev.By != "disabled") {
					out[key] = r
				}
			}
		}
	}
	// Overlay live gateway in-memory rests (which include failVerify rests
	// that are intentionally not persisted to rests.json).
	activeRestSource.RLock()
	fn := activeRestSource.f
	activeRestSource.RUnlock()
	if fn != nil {
		for user, r := range fn("antigravity") {
			if user == "" || (!r.Until.IsZero() && !r.Until.After(now)) {
				continue
			}
			key := strings.ToLower(strings.TrimSpace(user))
			entry := localRestEntry{
				Why:   r.Why,
				By:    r.By,
				Until: r.Until,
				Link:  r.Link,
				Agent: "antigravity",
				User:  user,
				Said:  r.Said,
			}
			prev, exists := out[key]
			if !exists || r.By == "disabled" || prev.By != "disabled" {
				out[key] = entry
			}
		}
	}
	return out
}

func trackOfSavedLogin(sl savedLogin, hasAuth bool, a googleAuth) string {
	hasUnified := agyUnified(sl.AgyUnified) || (hasAuth && a.Client == agyClientUnified)
	hasLegacy := hasAuth && a.Client != agyClientUnified && a.RefreshToken != ""
	switch {
	case hasUnified && hasLegacy:
		return "both"
	case hasUnified:
		return "unified"
	case hasLegacy:
		return "legacy"
	default:
		return "unknown"
	}
}

func checkPaceDuration(minD, maxD time.Duration) time.Duration {
	if minD < 0 || maxD < 0 {
		return 0
	}
	if minD == 0 && maxD == 0 {
		minD, maxD = 1500*time.Millisecond, 3500*time.Millisecond
	}
	if maxD <= minD {
		return minD
	}
	var b [8]byte
	_, _ = rand.Read(b[:])
	span := uint64(maxD - minD)
	return minD + time.Duration(binary.LittleEndian.Uint64(b[:])%span)
}

// CheckAntigravityAccounts checks saved Antigravity accounts serially with
// anti-burst pacing and per-account proxies, without burning inference quota.
func CheckAntigravityAccounts(ctx context.Context, opts AccountCheckOptions) []AccountCheck {
	results := []AccountCheck{}
	select {
	case agyCheckSem <- struct{}{}:
		defer func() { <-agyCheckSem }()
	case <-ctx.Done():
		return results
	}

	now := time.Now()
	logins := Logins("antigravity")
	rawAll := readLogins()
	rawByUser := map[string]savedLogin{}
	for _, sl := range rawAll {
		if sl.Agent == "antigravity" {
			rawByUser[strings.ToLower(strings.TrimSpace(sl.User))] = sl
		}
	}
	rests := readActiveAntigravityRests(now)

	want := map[string]bool{}
	for _, u := range opts.Users {
		u = strings.TrimSpace(u)
		if u != "" {
			want[strings.ToLower(u)] = true
		}
	}

	matchesWant := func(user string) bool {
		if len(want) == 0 {
			return true
		}
		alias := strings.ToLower(strings.TrimSpace(AccountLabelOf("antigravity", user)))
		return want[strings.ToLower(strings.TrimSpace(user))] || (alias != "" && want[alias])
	}

	var targets []Login
	seenTarget := map[string]bool{}
	for _, l := range logins {
		key := strings.ToLower(strings.TrimSpace(l.User))
		seenTarget[key] = true
		if matchesWant(l.User) {
			targets = append(targets, l)
		}
	}
	// Include raw Antigravity entries that Logins("antigravity") filtered out
	// (e.g. corrupt auth JSON or empty refresh_token) so local errors are surfaced.
	for _, sl := range rawAll {
		if sl.Agent != "antigravity" || strings.TrimSpace(sl.User) == "" {
			continue
		}
		key := strings.ToLower(strings.TrimSpace(sl.User))
		if seenTarget[key] {
			continue
		}
		seenTarget[key] = true
		if matchesWant(sl.User) {
			targets = append(targets, Login{Agent: "antigravity", User: sl.User, Plan: sl.Plan})
		}
	}

	probedNetwork := 0
	for _, l := range targets {
		if ctx.Err() != nil {
			break
		}
		sl := rawByUser[strings.ToLower(strings.TrimSpace(l.User))]
		if probedNetwork > 0 && !opts.LocalOnly {
			if d := checkPaceDuration(opts.DelayMin, opts.DelayMax); d > 0 {
				t := time.NewTimer(d)
				select {
				case <-ctx.Done():
					t.Stop()
					return results
				case <-t.C:
				}
			}
		}
		res, usedNet := checkOneAntigravityAccount(ctx, l, sl, rests[strings.ToLower(strings.TrimSpace(l.User))], opts)
		if usedNet {
			probedNetwork++
		}
		results = append(results, res)
		if opts.OnResult != nil {
			opts.OnResult(res)
		}
	}
	return results
}

func checkOneAntigravityAccount(ctx context.Context, l Login, sl savedLogin, rest localRestEntry, opts AccountCheckOptions) (AccountCheck, bool) {
	start := time.Now()
	res := AccountCheck{
		Agent:     "antigravity",
		User:      l.User,
		Alias:     cmp.Or(AccountLabelOf("antigravity", l.User), SeatNameOf("antigravity", l.User)),
		Active:    l.Active,
		On:        l.On,
		CheckedAt: start,
	}
	finish := func(usedNet bool) (AccountCheck, bool) {
		res.Millis = time.Since(start).Milliseconds()
		return res, usedNet
	}

	var a googleAuth
	hasAuth := len(sl.Auth) > 0 && json.Unmarshal(sl.Auth, &a) == nil
	res.Track = trackOfSavedLogin(sl, hasAuth, a)

	// 1. Local credential integrity & saved refusal / rest checks (0 network).
	if !hasAuth || strings.TrimSpace(a.RefreshToken) == "" {
		res.Status = HealthLocalError
		res.Source = "local"
		res.ReasonCode = "INVALID_CREDENTIALS"
		res.Message = "saved Antigravity sign-in is missing a refresh token; sign in again"
		return finish(false)
	}
	if a.Client == agyClientUnified && sl.AgyUnified != "" {
		if _, ok := agyUnifiedOf(sl.AgyUnified); !ok {
			res.Status = HealthLocalError
			res.Source = "local"
			res.ReasonCode = "CORRUPT_UNIFIED_SIDECAR"
			res.Message = "saved unified agy credentials could not be parsed; sign in again"
			return finish(false)
		}
	}
	if !opts.ForceNetwork {
		if l.Lapsed != "" || sl.Refused != "" {
			res.Status = HealthAuthRevoked
			res.Source = "local"
			res.ReasonCode = "REVOKED"
			res.Message = cmp.Or(l.Lapsed, "saved sign-in was revoked; sign in again")
			return finish(false)
		}
		if restVerdict(rest, &res) {
			return finish(false)
		}
	}
	if opts.LocalOnly {
		res.Status = HealthOK
		res.OK = true
		res.Source = "local"
		res.Message = "local credentials look intact"
		return finish(false)
	}

	g, ok := googleSaved("antigravity", sl)
	if !ok {
		res.Status = HealthLocalError
		res.Source = "local"
		res.ReasonCode = "UNREADABLE_ACCOUNT"
		res.Message = "could not load Antigravity account from logins.json"
		return finish(false)
	}

	// Route strictly through this account's own proxy (falling back to provider/global).
	acctCtx, cancel := context.WithTimeout(ViaLogin(ctx, "antigravity", l.User), 30*time.Second)
	defer cancel()

	if g.app.unified() {
		checkUnifiedAntigravity(acctCtx, g, &res)
	} else {
		checkLegacyAntigravity(acctCtx, g, &res)
	}
	// This check sends no model request, so it can pass while Google still
	// refuses those, and the gateway goes on resting the account either way.
	if res.OK && restVerdict(rest, &res) {
		res.OK = false
		until := ""
		if !rest.Until.IsZero() {
			until = " until " + rest.Until.Local().Format("Jan 2 15:04")
		}
		res.Message = "Google's account check passes now, but the last request was refused and magpie rests the account" + until + "; if that is settled, end its rest on the Routing page"
	}
	return finish(true)
}

// restVerdict puts in res what the gateway's rest says of the account, and
// whether it is one the user has to settle (verification, a restriction).
func restVerdict(rest localRestEntry, res *AccountCheck) bool {
	switch {
	case rest.By == "disabled" || rest.Why == "restricted":
		res.Status = HealthSuspended
		res.ReasonCode = "TOS_DISABLED"
		res.Message = cmp.Or(rest.Said, "account is marked restricted/disabled in rests.json")
	case rest.Why == "verify":
		res.Status = HealthVerifyRequired
		res.ReasonCode = "VALIDATION_REQUIRED"
		res.VerifyURL = safeVerifyHTTPS(rest.Link)
		res.Message = cmp.Or(rest.Said, "account requires Google verification")
	default:
		return false
	}
	res.Source = "rest"
	return true
}

func checkUnifiedAntigravity(ctx context.Context, g googleAccount, res *AccountCheck) {
	// Reuse any live access token without forcing a token refresh.
	cur := g.currentAuth()
	usedLive := cur.live()
	if !usedLive {
		raw, err := g.unifiedForRenewal()
		if err != nil {
			classifyProbeError(err, "agy_cli", res)
			return
		}
		renewed, err := agyUsage(ctx, raw, true)
		if err != nil {
			classifyProbeError(err, "agy_cli", res)
			return
		}
		if _, err := g.keepUnifiedToken(renewed.signIn); err != nil {
			classifyProbeError(err, "agy_cli", res)
			return
		}
	}

	var cfg aicodeConfigReply
	err := g.aicodeGet(ctx, "/v1alpha:fetchConfig", &cfg)
	if err != nil && usedLive && codeAssistStatus(err) == http.StatusUnauthorized {
		// Cached live token rejected by server: try one renewal via agy CLI.
		raw, rerr := g.unifiedForRenewal()
		if rerr != nil {
			classifyProbeError(err, "aicode", res)
			return
		}
		renewed, rerr := agyUsage(ctx, raw, true)
		if rerr != nil {
			classifyProbeError(rerr, "agy_cli", res)
			return
		}
		if _, rerr := g.keepUnifiedToken(renewed.signIn); rerr != nil {
			classifyProbeError(rerr, "agy_cli", res)
			return
		}
		err = g.aicodeGet(ctx, "/v1alpha:fetchConfig", &cfg)
	}
	if err != nil {
		classifyProbeError(err, "aicode", res)
		return
	}

	kept := 0
	for _, e := range cfg.AvailableExperiences {
		id := e.Name
		if id == "" || antigravityHidden[id] || strings.HasPrefix(id, "chat_") || strings.HasPrefix(id, "tab_") {
			continue
		}
		if e.SurfaceConfig != nil && e.SurfaceConfig.Disabled {
			continue
		}
		kept++
	}
	if kept == 0 {
		res.Status = HealthNoModels
		res.Source = "aicode"
		res.ReasonCode = "NO_MODELS"
		res.Message = fmt.Sprintf("fetchConfig returned %d experiences, 0 enabled chat models", len(cfg.AvailableExperiences))
		return
	}

	var qr aicodeQuotaReply
	if err := g.aicodeGet(ctx, "/v1alpha:fetchQuotaStatus", &qr); err != nil {
		if isAccountFatalError(err) {
			classifyProbeError(err, "aicode", res)
			return
		}
		res.Status = HealthOK
		res.OK = true
		res.Source = "aicode"
		res.Message = fmt.Sprintf("%d models available (quota status skipped: %v)", kept, err)
		return
	}

	exhausted, earliestReset := aicodeQuotaExhausted(qr)
	if exhausted {
		res.Status = HealthQuotaExhausted
		res.Source = "aicode"
		res.ReasonCode = "QUOTA_EXHAUSTED"
		if !earliestReset.IsZero() {
			res.Message = fmt.Sprintf("%d models available, all quota windows at 0%% (resets %s)", kept, earliestReset.Local().Format("Jan 2 15:04"))
		} else {
			res.Message = fmt.Sprintf("%d models available, all quota windows at 0%%", kept)
		}
		return
	}

	res.Status = HealthOK
	res.OK = true
	res.Source = "aicode"
	res.Message = fmt.Sprintf("%d models available", kept)
}

func aicodeQuotaExhausted(qr aicodeQuotaReply) (bool, time.Time) {
	checked := 0
	var earliest time.Time
	noteReset := func(raw string) {
		if t, err := time.Parse(time.RFC3339, raw); err == nil && !t.IsZero() {
			if earliest.IsZero() || t.Before(earliest) {
				earliest = t
			}
		}
	}
	if qr.QuotaSummary != nil && len(qr.QuotaSummary.Groups) > 0 {
		for _, gr := range qr.QuotaSummary.Groups {
			for _, b := range gr.Buckets {
				if b.Disabled {
					continue
				}
				checked++
				if b.RemainingFraction != nil && *b.RemainingFraction > 0 {
					return false, time.Time{}
				}
				noteReset(b.ResetTime)
			}
		}
	} else {
		for _, b := range qr.Buckets {
			if b.Model.ModelID == "" {
				continue
			}
			checked++
			if b.RemainingFraction != nil && *b.RemainingFraction > 0 {
				return false, time.Time{}
			}
			noteReset(b.ResetTime)
		}
	}
	return checked > 0, earliest
}

func checkLegacyAntigravity(ctx context.Context, g googleAccount, res *AccountCheck) {
	usedLive := g.currentAuth().live()
	if _, err := g.token(ctx); err != nil {
		classifyProbeError(err, "oauth", res)
		return
	}

	var load loadCodeAssistReply
	body := map[string]any{"metadata": map[string]any{"ideType": "ANTIGRAVITY"}}
	err := g.call(ctx, g.app.loadBase, "loadCodeAssist", body, &load, nil)
	if err != nil && usedLive && codeAssistStatus(err) == http.StatusUnauthorized {
		// Stale cached access token rejected: force one OAuth refresh and retry.
		forgetGoogleToken(g.auth.RefreshToken)
		g.auth.AccessToken = ""
		g.auth.Expiry = 0
		if _, rerr := g.token(ctx); rerr != nil {
			classifyProbeError(rerr, "oauth", res)
			return
		}
		err = g.call(ctx, g.app.loadBase, "loadCodeAssist", body, &load, nil)
	}
	if err != nil {
		classifyProbeError(err, "code_assist", res)
		return
	}

	project := cmp.Or(string(load.CloudaicompanionProject), g.auth.Project)
	cur, paid := load.tiers()
	if cur == "" && paid == "" && len(load.IneligibleTiers) > 0 {
		classifyIneligibleTiers(load, res)
		return
	}
	if project == "" {
		if len(load.IneligibleTiers) > 0 {
			classifyIneligibleTiers(load, res)
			return
		}
		res.Status = HealthIneligible
		res.Source = "code_assist"
		res.ReasonCode = "NO_PROJECT"
		res.Message = "loadCodeAssist returned no Google Cloud project for this account"
		return
	}

	// Probe fetchAvailableModels directly using the resolved project and tier.
	p := googleProject{id: project, plan: load.plan(), tier: cur, paid: paid, known: true}
	var modelsRes struct {
		Models map[string]struct {
			Disabled  bool `json:"disabled"`
			QuotaInfo *struct {
				RemainingFraction *float64 `json:"remainingFraction"`
				ResetTime         string   `json:"resetTime"`
			} `json:"quotaInfo"`
		} `json:"models"`
	}
	err = nil
	for _, t := range g.askTiers(p) {
		reqBody := projectIn(map[string]any{}, p.id)
		if t != "" {
			reqBody["entitlement"] = map[string]any{"userTier": t}
		}
		if err = g.call(ctx, g.app.base, "fetchAvailableModels", reqBody, &modelsRes, nil); err == nil {
			break
		}
		if ctx.Err() != nil {
			break
		}
		if t != "" && codeAssistStatus(err) == http.StatusBadRequest {
			g.tierRefused(p, t)
			continue
		}
		if isAccountFatalError(err) {
			break
		}
	}
	if err != nil {
		classifyProbeError(err, "code_assist", res)
		return
	}

	kept, withQuota, anyRemaining := 0, 0, false
	var earliestReset time.Time
	for id, m := range modelsRes.Models {
		if antigravityHidden[id] || strings.HasPrefix(id, "chat_") || strings.HasPrefix(id, "tab_") || m.Disabled {
			continue
		}
		kept++
		if m.QuotaInfo != nil {
			withQuota++
			if m.QuotaInfo.RemainingFraction != nil && *m.QuotaInfo.RemainingFraction > 0 {
				anyRemaining = true
			}
			if t, perr := time.Parse(time.RFC3339, m.QuotaInfo.ResetTime); perr == nil && !t.IsZero() {
				if earliestReset.IsZero() || t.Before(earliestReset) {
					earliestReset = t
				}
			}
		}
	}
	if kept == 0 {
		res.Status = HealthNoModels
		res.Source = "code_assist"
		res.ReasonCode = "NO_MODELS"
		res.Message = fmt.Sprintf("fetchAvailableModels returned %d models, 0 enabled chat models", len(modelsRes.Models))
		return
	}
	if withQuota > 0 && !anyRemaining {
		res.Status = HealthQuotaExhausted
		res.Source = "code_assist"
		res.ReasonCode = "QUOTA_EXHAUSTED"
		if !earliestReset.IsZero() {
			res.Message = fmt.Sprintf("%d models available, all quota windows at 0%% (resets %s)", kept, earliestReset.Local().Format("Jan 2 15:04"))
		} else {
			res.Message = fmt.Sprintf("%d models available, all quota windows at 0%%", kept)
		}
		return
	}

	res.Status = HealthOK
	res.OK = true
	res.Source = "code_assist"
	res.Message = fmt.Sprintf("%d models available", kept)
}

func classifyIneligibleTiers(load loadCodeAssistReply, res *AccountCheck) {
	res.Source = "code_assist"
	for _, t := range load.IneligibleTiers {
		code := strings.ToUpper(strings.TrimSpace(t.ReasonCode))
		msg := cmp.Or(t.ValidationErrorMessage, t.ReasonMessage, t.ReasonCode)
		switch {
		case code == "VALIDATION_REQUIRED" || strings.Contains(strings.ToLower(msg), "verify your account"):
			res.Status = HealthVerifyRequired
			res.ReasonCode = cmp.Or(t.ReasonCode, "VALIDATION_REQUIRED")
			res.VerifyURL = safeVerifyHTTPS(t.ValidationURL)
			if res.VerifyURL == "" {
				if link, ok := Verification([]byte(msg)); ok {
					res.VerifyURL = safeVerifyHTTPS(link)
				}
			}
			res.Message = cmp.Or(msg, "Google requires account verification")
			return
		case strings.Contains(code, "TOS") || strings.Contains(code, "SUSPEND") || strings.Contains(code, "DISABLE") ||
			strings.Contains(strings.ToLower(msg), "terms of service"):
			res.Status = HealthSuspended
			res.ReasonCode = cmp.Or(t.ReasonCode, "TOS_VIOLATION")
			res.Message = cmp.Or(msg, "account disabled or suspended by Google")
			return
		case strings.Contains(code, "REGION") || strings.Contains(code, "COUNTRY") || strings.Contains(code, "LOCATION") ||
			strings.Contains(strings.ToLower(msg), "location is not supported"):
			res.Status = HealthRegionUnsupported
			res.ReasonCode = cmp.Or(t.ReasonCode, "UNSUPPORTED_REGION")
			res.Message = cmp.Or(msg, "account region is not supported")
			return
		}
	}
	first := load.IneligibleTiers[0]
	res.Status = HealthIneligible
	res.ReasonCode = cmp.Or(first.ReasonCode, "INELIGIBLE")
	res.Message = cmp.Or(first.ReasonMessage, first.ValidationErrorMessage, "account is ineligible for Antigravity")
}

func classifyProbeError(err error, source string, res *AccountCheck) {
	res.Source = source
	if err == nil {
		res.Status = HealthOK
		res.OK = true
		return
	}
	msg := err.Error()
	low := strings.ToLower(msg)
	var tr *tokenRefused
	if errors.As(err, &tr) || strings.Contains(low, "invalid_grant") || strings.Contains(low, "expired or revoked") ||
		strings.Contains(low, "invalid_rapt") || strings.Contains(low, "signed out") {
		res.Status = HealthAuthRevoked
		res.ReasonCode = "TOKEN_REVOKED"
		res.Message = msg
		return
	}
	if link, ok := Verification([]byte(msg)); ok {
		res.Status = HealthVerifyRequired
		res.ReasonCode = "VALIDATION_REQUIRED"
		res.VerifyURL = safeVerifyHTTPS(link)
		res.Message = msg
		return
	}
	if strings.Contains(low, "disabled in this account for violation of terms of service") {
		res.Status = HealthSuspended
		res.ReasonCode = "TOS_VIOLATION"
		res.Message = msg
		return
	}
	if strings.Contains(low, "account_inactive") {
		res.Status = HealthInactive
		res.ReasonCode = "ACCOUNT_INACTIVE"
		res.Message = msg
		return
	}
	if strings.Contains(low, "user location is not supported for the api use") {
		res.Status = HealthRegionUnsupported
		res.ReasonCode = "UNSUPPORTED_REGION"
		res.Message = msg
		return
	}
	if codeAssistStatus(err) == http.StatusUnauthorized {
		res.Status = HealthAuthRevoked
		res.ReasonCode = "UNAUTHORIZED"
		res.Message = msg
		return
	}
	res.Status = HealthTransient
	res.ReasonCode = "ERROR"
	res.Message = msg
}
