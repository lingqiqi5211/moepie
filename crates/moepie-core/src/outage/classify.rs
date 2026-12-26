use super::{
    body::*,
    timing::{back_in, header},
    timing_words::RESETS_WHEN,
    words::*,
    *,
};
use Reason::*;

impl Target<'_> {
    pub(super) fn account(&self) -> bool {
        !self.agent.is_empty()
    }
    pub(super) fn model_key(&self) -> String {
        if self.model.is_empty() {
            self.key.into()
        } else {
            format!("{}/{}", self.key, self.model)
        }
    }
    pub(super) fn google(&self) -> bool {
        matches!(self.vendor, Vendor::Antigravity | Vendor::Gemini)
            && (self.account() || self.plugin)
    }
    pub(super) fn claude(&self) -> bool {
        self.vendor == Vendor::Claude && self.agent == "claude"
    }
    pub(super) fn free_pool(&self, b: &ErrorBody, marked: bool) -> bool {
        self.vendor == Vendor::OpenRouter
            && self.model.ends_with(":free")
            && (marked
                || b.json["error"]["metadata"]["limit_source"] == "upstream_provider_shared_pool")
    }
}
fn revoked(t: Target<'_>, b: &ErrorBody) -> bool {
    const SIGN_IN: [&str; 12] = [
        "OAuth session expired and could not be refreshed",
        "OAuth token revoked",
        "OAuth access token has been revoked",
        "Not logged in · Please run /login",
        "Login expired · Please run /login",
        "Authentication required · Sign in again to continue",
        "Failed to authenticate. API Error: 401",
        "Please run /login · API Error: 401",
        "Claude Code could not authenticate this account; sign in again in magpie",
        "Claude Code is no longer signed in; sign in again in magpie",
        "its sign-in is gone; sign in again",
        "sign in to this account again in magpie",
    ];
    (b.status >= 400 && t.claude() && SIGN_IN.iter().any(|s| b.words.contains(s)))
        || (b.status == 401
            && t.account()
            && !t.plugin
            && !t.user.is_empty()
            && !matches!(t.agent, "claude" | "copilot")
            && REVOKED_WORDS.is_match(&b.words))
}
fn vendor_reason(t: Target<'_>, b: &ErrorBody) -> Option<Reason> {
    let s = &b.words;
    let v = &b.json;
    let code = b.status;
    if revoked(t, b) {
        return Some(Auth);
    }
    match t.vendor {
        Vendor::Claude
            if (400..500).contains(&code)
                && (!t.account() || t.claude())
                && CLAUDE_OFF_WORDS.is_match(s) =>
        {
            Some(Restricted)
        }
        Vendor::WorkBuddy
            if code >= 400
                && t.account()
                && (WB_RESTRICTED_WORDS.is_match(s)
                    || [v, &v["data"], &v["error"]]
                        .iter()
                        .any(|e| e["code"] == 11140 || e["code"] == "11140")) =>
        {
            Some(Restricted)
        }
        Vendor::Antigravity | Vendor::Gemini
            if t.google() && code == 403 && GOOGLE_TO_S.is_match(s) =>
        {
            Some(Restricted)
        }
        Vendor::DashScope
            if code == 429
                && !s.to_ascii_lowercase().contains("free allocated quota")
                && !LONG_WORDS.is_match(&URL_WORDS.replace_all(s, ""))
                && DASH_SCOPE_TOKEN_RATE.is_match(s) =>
        {
            Some(Rate)
        }
        Vendor::Grok
            if code == 402
                && t.account()
                && s.to_ascii_lowercase().contains("usage balance exhausted") =>
        {
            Some(Quota)
        }
        Vendor::OpenCode if code == 429 && FREE_USAGE_LIMIT.is_match(s) => Some(Quota),
        Vendor::Copilot if code == 402 && t.agent == "copilot" => Some(Quota),
        _ => None,
    }
}
fn generic(b: &ErrorBody) -> Reason {
    let s = &b.words;
    let code = b.status;
    if code == 502 && (PROXY_DOWN.is_match(s) || s.contains("closed before sent")) {
        return Proxy;
    }
    if matches!(code, 401 | 403) && verification(s, &b.json) {
        return Verify;
    }
    if CUT_WORDS.is_match(s) {
        return Cut;
    }
    const RESTRICTIONS: [&str; 2] = [
        "WorkBuddy restricted this account for unusual activity; it stays out until WorkBuddy lifts that, which an appeal (Submit feedback in WorkBuddy) asks for",
        "ZCode's risk control blocked this account for unusual activity (code 3012); it rests, and the group's other providers are used. If the ZCode app fails on this account too, only ZCode support can lift the block",
    ];
    if code >= 400 && RESTRICTIONS.iter().any(|text| s.contains(text)) {
        return Restricted;
    }
    if matches!(code, 400 | 413 | 422) && too_long(s) {
        return Overflow;
    }
    if code >= 400 && !matches!(code, 401 | 402) && demanded(s) {
        return if code == 429 { Rate } else { Other };
    }
    let credit = CREDIT_WORDS.is_match(s);
    let used = USED_UP_WORDS.is_match(s);
    let broke = BROKE_WORDS.is_match(s);
    let insufficient = s.contains("insufficient_quota");
    if code == 402 && used && !credit && !insufficient {
        return Quota;
    }
    if code == 402 || credit && (code != 429 || broke) || insufficient {
        return Credit;
    }
    if code == 429 {
        if RESETS_WHEN.is_match(s) {
            return Quota;
        }
        let plain = URL_WORDS.replace_all(s, "");
        if MINUTE_WORDS.is_match(&plain) && !LONG_WORDS.is_match(&plain) && !broke
            || !credit && back_in(s).is_some_and(|d| d.as_secs_f64() <= 240.)
            || RATE_WORDS.is_match(s) && !PLANNED_WORDS.is_match(&plain)
        {
            return Rate;
        }
    }
    if code >= 500 && QUOTA_CODES.is_match(s)
        || code < 500 && used
        || code == 429 && PLANNED_WORDS.is_match(s)
    {
        Quota
    } else if code == 429 {
        Rate
    } else {
        Other
    }
}
fn retired(t: Target<'_>, b: &ErrorBody) -> bool {
    let s = &b.words;
    match b.status {
        401 => t.vendor == Vendor::OpenCode && ZEN_MODEL_GONE.is_match(s),
        400 | 404 | 410 | 422 => {
            b.refusal.is_none()
                && !QUOTA_WORDS.is_match(s)
                && (RETIRED_WORDS.is_match(s)
                    || t.vendor == Vendor::OpenCode && OPEN_CODE_NOT_INCLUDED.is_match(s))
        }
        _ => false,
    }
}
fn unserved(s: &str) -> bool {
    MODEL_UNSERVED.is_match(s) && !QUOTA_WORDS.is_match(s) && !REFUSED_WORDS.is_match(s)
}
fn missing(t: Target<'_>, b: &ErrorBody) -> bool {
    let s = &b.words;
    if t.vendor == Vendor::Zcode
        && t.model.to_ascii_lowercase().ends_with("-trial")
        && b.status >= 400
        && blocked(s)
    {
        return true;
    }
    match b.status {
        500.. => POOL_LAST_ERROR.captures(s).is_some_and(|m| {
            unserved(&m[1]) || RETIRED_WORDS.is_match(&m[1]) && !QUOTA_WORDS.is_match(&m[1])
        }),
        404 if t.google()
            && !t.plugin
            && (s.contains("NOT_FOUND") || s.to_ascii_lowercase().contains("not found")) =>
        {
            true
        }
        400 | 403 | 404 | 422 => unserved(s),
        _ => false,
    }
}
fn shape(s: &str) -> bool {
    SHAPE_WORDS.is_match(s)
        || UNSAID_WORDS.is_match(s)
        || s.to_ascii_lowercase().contains("upstream request failed")
        || endpoint_words(s)
}
/// Only positive API mismatch evidence may suppress a configured endpoint.
pub fn wrong_endpoint(status: u16, message: &str) -> bool {
    (400..500).contains(&status) && endpoint_words(message)
}
fn endpoint_words(s: &str) -> bool {
    const ENDPOINT: &[&str] = &[
        "not a chat model",
        "not supported in the v1/chat/completions",
        "not supported in /v1/chat/completions",
        "not supported in the v1/responses",
        "not supported in /v1/responses",
        "only supported in v1/responses",
        "only supported in /v1/responses",
        "use v1/completions",
        "use /v1/completions",
        "use v1/responses",
        "use /v1/responses",
        "use v1/chat/completions",
        "use /v1/chat/completions",
        "not accessible via the",
        "unsupported_api_for_model",
        "no model endpoints available given user constraints",
        "is not supported for format",
        "does not support this protocol",
        "requires responses",
        "不支持 /v1/chat/completions 接口",
        "改用 /v1/responses",
    ];
    let lower = s.to_ascii_lowercase();
    ENDPOINT.iter().any(|p| lower.contains(p))
}
fn arrival(b: &ErrorBody) -> bool {
    let e = &b.json["error"];
    b.status == 400
        && e["code"] == "invalid_request"
        && e["message"] == "The request body did not arrive in time."
}
const CODEX_RESET: &str = "This usually passes, so magpie asked again without resting the account.";
/// The model said nothing or the connection dropped. Another member is asked
/// and the account stays in rotation.
fn blameless(b: &ErrorBody) -> bool {
    let said = super::wire::said(&b.json).unwrap_or_default();
    let says = |words: &str| b.words.contains(words) || said.contains(words);
    arrival(b)
        || b.status == 503 && says(CODEX_RESET)
        || [
            EMPTY,
            FINISH_FAILED,
            EMPTY_COMPLETED,
            "which is no error, not an API reply",
        ]
        .into_iter()
        .any(says)
}
fn retryable(b: &ErrorBody, g: Reason, retired: bool) -> bool {
    let s = &b.words;
    let status = b.status;
    if g == Overflow {
        return false;
    }
    arrival(b)
        || matches!(status,401..=404|408|429|500..)
        || retired
        || status >= 400 && blocked(s)
        || (400..500).contains(&status) && (g == Credit || CLAUDE_OFF_WORDS.is_match(s))
        || matches!(status, 400 | 422)
            && (QUOTA_WORDS.is_match(s)
                || MODEL_UNSERVED.is_match(s)
                || REFUSED_WORDS.is_match(s)
                || REGION_WORDS.is_match(s)
                || shape(s))
}
fn busy(b: &ErrorBody, why: Reason, walled: bool) -> bool {
    match why {
        Overloaded => true,
        Other => {
            matches!(b.status, 408 | 500 | 502..=504 | 529) && !b.words.contains("did not stream")
        }
        Rate if b.status == 429 && !walled => {
            let words = &b.words;
            let plain = URL_WORDS.replace_all(words, "");
            !CREDIT_WORDS.is_match(words)
                || demanded(words)
                || MINUTE_WORDS.is_match(&plain) && !LONG_WORDS.is_match(&plain)
        }
        _ => false,
    }
}
fn passing(
    b: &ErrorBody,
    reply: &Reply<'_>,
    again: u32,
    g: Reason,
    walled: bool,
) -> Option<Duration> {
    if !header(reply.headers, "x-magpie-answered-there").is_empty() {
        return None;
    }
    let wait =
        retry_after(reply.headers, reply.now).unwrap_or(Duration::from_secs(1 << again.min(4)));
    if wait > Duration::from_secs(8) {
        return None;
    }
    let ok = match b.status {
        408 | 500 | 502..=504 | 529 => {
            !b.words.contains("did not stream")
                && again < if b.words.contains(EMPTY) { 1 } else { 2 }
        }
        429 => again < 3 && g == Rate && !CREDIT_WORDS.is_match(&b.words) && !walled,
        _ => again < 2 && (arrival(b) || REGION_WORDS.is_match(&b.words)),
    };
    ok.then_some(wait)
}
fn plain(b: &ErrorBody) -> Option<String> {
    let s = &b.words;
    if b.status == 403 {
        return Some("403".into());
    }
    if !matches!(b.status, 500 | 502 | 503)
        || OVERLOAD_WORDS.is_match(s)
        || s.contains("did not stream")
        || s.contains(CODEX_RESET)
    {
        return None;
    }
    let words = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if words.is_empty() {
        return None;
    }
    let normalized = ID_RUN.replace_all(&words, "#");
    // Only equality matters to the route runner. Hash before redaction so
    // unrelated errors cannot collapse to the same user-facing explanation.
    use std::hash::{DefaultHasher, Hasher};
    let mut hash = DefaultHasher::new();
    let bytes = normalized.as_bytes();
    hash.write(&bytes[..bytes.len().min(512)]);
    Some(format!("{} {:016x}", b.status, hash.finish()))
}
struct Diagnosis {
    base: Reason,
    retired: bool,
}

fn reason(
    t: Target<'_>,
    reply: &Reply<'_>,
    b: &ErrorBody,
    o: &Options<'_>,
    diagnosis: Diagnosis,
) -> Reason {
    let Diagnosis { base, retired } = diagnosis;
    let s = &b.words;
    let code = b.status;
    if b.refusal.is_some() && code >= 400 || !header(reply.headers, "x-magpie-refused").is_empty() {
        return Refused;
    }
    if !header(reply.headers, "x-magpie-zdr-refused").is_empty()
        || matches!(code, 400 | 422) && ZDR_CODED.is_match(s)
    {
        return Zdr;
    }
    if code >= 400 && REGION_WORDS.is_match(s) {
        return Region;
    }
    if t.vendor == Vendor::Antigravity
        && t.account()
        && o.antigravity_turn
        && code == 429
        && s.to_ascii_lowercase()
            .contains("resource has been exhausted")
    {
        return Prompt;
    }
    if code >= 400 && REFUSED_WORDS.is_match(s) {
        return Prompt;
    }
    if code >= 400 && PROTECTION_WORDS.is_match(s) {
        return Protection;
    }
    if code == 502 && o.offline && CONN_FAILED.is_match(s) && base != Proxy {
        return Offline;
    }
    if let Some(r) = vendor_reason(t, b) {
        return r;
    }
    if base != Other {
        return base;
    }
    if retired || missing(t, b) {
        return Unserved;
    }
    if matches!(code, 400 | 413 | 422 | 500 | 502..=504)
        && o.context > 0
        && o.tokens as f64 >= o.context as f64 * 1.2
        && !QUOTA_WORDS.is_match(s)
        && !MODEL_UNSERVED.is_match(s)
        && !blocked(s)
    {
        return Overflow;
    }
    if matches!(code, 400 | 422)
        && (!header(reply.headers, "x-magpie-shape-told").is_empty()
            || (shape(s) || CUSTOM_TOOL_REFUSAL.is_match(s))
                && !QUOTA_WORDS.is_match(s)
                && !CREDIT_WORDS.is_match(s)
                && !MODEL_UNSERVED.is_match(s))
    {
        return Shape;
    }
    if !t.model.is_empty()
        && (code == 529
            || code >= 500 && s.to_ascii_lowercase().contains("overloaded")
            || code >= 400 && !matches!(code, 401 | 402) && demanded(s))
    {
        return Overloaded;
    }
    Other
}
fn explanation(t: Target<'_>, b: &ErrorBody, o: &Options<'_>, why: Reason, base: Reason) -> String {
    let mut msg = message(b);
    match why {
        Quota
            if t.vendor == Vendor::OpenCode
                && b.status == 429
                && FREE_USAGE_LIMIT.is_match(&b.words) =>
        {
            if !msg.to_ascii_lowercase().contains("opencode free tier") {
                msg = format!(
                    "OpenCode free tier usage limit or restriction reached (not an API key error): {msg}"
                );
            }
        }
        Refused => {
            if let Some(note) = &b.refusal {
                // Long enough for the vendor's own advice after its reason.
                msg = clean(note, 1000)
            }
        }
        Region => {
            let who = if GOOGLE_REGION_WORDS.is_match(&b.words) {
                "Google"
            } else {
                "the vendor"
            };
            let model = safe(t.model);
            msg += &format!(
                " — {who} doesn't serve {model} to requests from the region this one left from: a regional restriction on the model, not on the account, so no account rests for it and the provider's other models may still answer. Use another provider for {model}, or give the provider a proxy in a region {who} serves (its Proxy setting)"
            )
        }
        Verify => msg = verify_message(b, &msg),
        Overflow if base != Overflow => {
            msg = format!(
                "prompt is too long: about {} tokens, more than {}'s context window of {} ({})",
                o.tokens,
                safe(t.model),
                o.context,
                msg
            )
        }
        _ => {}
    }
    msg
}

pub fn classify(
    target: Target<'_>,
    reply: Reply<'_>,
    options: &Options<'_>,
    history: &RestTable,
) -> Option<Decision> {
    let b = ErrorBody::read(target.vendor, reply.status, reply.headers, reply.body)?;
    let base = generic(&b);
    let retired = retired(target, &b);
    let no_room = b.status == 503
        && b.words
            .contains("Claude Code processes are running, as many as may run at once");
    let why = if no_room {
        Other // also for a prompt that looks too long: it was never asked
    } else {
        reason(target, &reply, &b, options, Diagnosis { base, retired })
    };
    let walled = b.json["error"]["code"] == "user_model_rate_limited";
    let retryable = retryable(&b, base, retired);
    let message = explanation(target, &b, options, why, base);
    let mut class = match why {
        // All Claude accounts share the local process limit.
        _ if no_room => FailureClass::Transient,
        Region | Overflow | Zdr | Prompt | Refused | Shape | Protection | Cut => {
            FailureClass::Request
        }
        Auth => FailureClass::Account,
        Proxy | Offline => FailureClass::Transient,
        // The client is told and nobody else is asked, so nobody rests.
        _ if b.status != 0 && !retryable => FailureClass::Request,
        _ if blameless(&b) => FailureClass::Transient,
        Unserved | Overloaded => FailureClass::Model,
        _ => FailureClass::Account,
    };
    // No wait brings a sign-in back. The account is passed over until it has one.
    let rest = if why != Auth && matches!(class, FailureClass::Account | FailureClass::Model) {
        let classified = backoff::Classified {
            body: &b,
            reason: why,
            message: &message,
        };
        backoff::plan(target, &reply, options, history, classified)
    } else {
        None
    };
    if rest.as_ref().is_some_and(|r| r.scope() == Scope::Model) {
        class = FailureClass::Model
    }
    Some(Decision {
        class,
        reason: why,
        status: b.status,
        message,
        rest,
        retryable,
        busy: !no_room
            && busy(&b, why, walled)
            && header(reply.headers, "x-magpie-answered-there").is_empty(),
        passing: passing(&b, &reply, options.again, base, walled)
            .filter(|_| why != Auth && !no_room),
        retired,
        walled,
        plain: if why == Other && !no_room {
            plain(&b)
        } else {
            None
        },
        shared_pool: target.free_pool(&b, options.shared_pool),
        no_allowance_reading: why == Quota
            && target.account()
            && options.allowance.is_none_or(|a| a.limits.is_empty()),
        credits_again: b.status == 429
            && base == Quota
            && target.agent == "codex"
            && options.spend_credits
            && options.allowance.is_some_and(Allowance::on_credits),
        vendor_said_when: retry_after(reply.headers, reply.now).is_some()
            || header(reply.headers, "x-magpie-resets-at")
                .parse()
                .ok()
                .and_then(|n| timing::epoch(n, reply.now))
                .is_some()
            || timing::reset(&b.words, &b.json, reply.now).is_some(),
        late_rests: !no_room
            && !too_long(&b.words)
            && !REFUSED_WORDS.is_match(&b.words)
            && !PROTECTION_WORDS.is_match(&b.words)
            && !local(&b.words),
    })
}
