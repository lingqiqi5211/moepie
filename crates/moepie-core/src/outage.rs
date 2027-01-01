//! Facts for routing. The caller owns the clock, account identities and retry policy.
use crate::allowance::Allowance;
use jiff::Timestamp;
use reqwest::header::HeaderMap;
use std::time::Duration;
trait Deadline {
    fn after(self, d: Duration) -> Timestamp;
}
impl Deadline for Timestamp {
    fn after(self, d: Duration) -> Timestamp {
        self.checked_add(d).unwrap_or(Timestamp::MAX)
    }
}
mod backoff;
mod body;
mod classify;
mod details;
mod fault;
pub use fault::{Fault, event_fault, fault};
mod redact;
mod store;
mod table;
mod writer;
pub use store::Served;
pub use writer::OutageStore;
mod wire;
mod words;
pub use body::{empty_reply, retry_headers, text_status};

/// Apply the same credential and path rules to diagnostics from a child process.
#[doc(hidden)]
pub fn clean_diagnostic(text: &str, max_chars: usize) -> String {
    redact::clean(text, max_chars)
}

#[doc(hidden)]
pub fn exceeds_context(message: &str) -> bool {
    body::too_long(message)
}
#[doc(hidden)]
pub fn protection_unavailable(message: &str) -> bool {
    words::PROTECTION_WORDS.is_match(message)
}
#[doc(hidden)]
pub fn revoked_sign_in(status: u16, body: &[u8]) -> bool {
    status == 401 && words::REVOKED_WORDS.is_match(&String::from_utf8_lossy(body))
}
/// Plugin-only exception for a vendor returning 401 for an unavailable model.
/// Inspect the caller's existing error prefix. The outage classifier uses a
/// different 32 KiB limit and applies extra diagnostics rules.
#[doc(hidden)]
pub fn plugin_model_only_401(status: u16, body: &[u8]) -> bool {
    static SIGN_IN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        words::compile(r"(?i)token|api(?u:.)?key|credential|sign(?u:.)?in|log(?u:.)?in|expired|session|令牌|密钥|登录|过期")
            .expect("plugin sign-in words")
    });
    if status != 401 || body.is_empty() {
        return false;
    }
    fn append(value: &serde_json::Value, words: &mut String) {
        match value {
            serde_json::Value::String(s) => {
                words.push('\n');
                words.push_str(s);
            }
            serde_json::Value::Object(o) => o.values().for_each(|v| append(v, words)),
            serde_json::Value::Array(a) => a.iter().for_each(|v| append(v, words)),
            _ => {}
        }
    }
    let head = &body[..body.len().min(64 << 10)];
    let mut text = String::from_utf8_lossy(head);
    if text.contains("\\u")
        && let Ok(json) = serde_json::from_slice(head)
    {
        append(&json, text.to_mut());
    }
    words::MODEL_UNSERVED.is_match(&text) && !SIGN_IN.is_match(&text)
}

#[doc(hidden)]
pub fn error_message(value: &serde_json::Value) -> Option<&str> {
    wire::said(value)
}
/// Extract the same bounded API error text used for outage reports.
#[doc(hidden)]
pub fn http_error_text(
    vendor: Vendor,
    status: reqwest::StatusCode,
    headers: &HeaderMap,
    raw: &[u8],
) -> String {
    body::ErrorBody::read(vendor, status.as_u16(), headers, raw).map_or_else(
        || status.canonical_reason().unwrap_or_default().to_owned(),
        |error| body::message(&error),
    )
}
pub use classify::{classify, wrong_endpoint};
pub use table::{ProbeQueue, RestTable};
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureClass {
    Account,
    Model,
    Request,
    Transient,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Account,
    Model,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    Credit,
    Quota,
    Rate,
    Restricted,
    Verify,
    Auth,
    Refused,
    Shape,
    Prompt,
    Region,
    Protection,
    Zdr,
    Overflow,
    Proxy,
    Offline,
    Cut,
    Overloaded,
    Slow,
    Unserved,
    Other,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum By {
    Credit,
    Quota,
    Credits,
    Window,
    RetryAfter,
    Resets,
    Cooldown,
    Backoff,
    Restricted,
    Disabled,
    Verify,
    Overloaded,
}
pub use moepie_protocol::vendor::Vendor;
/// `key` is a stable provider, provider#key-id or provider@account-id. Never a credential.
#[derive(Clone, Copy, Default)]
pub struct Target<'a> {
    pub key: &'a str,
    /// Account-less key readings use a separate stable ID for renewal callbacks.
    pub allowance_id: &'a str,
    pub model: &'a str,
    /// Identify the upstream that actually spoke, including through a relay.
    pub vendor: Vendor,
    pub agent: &'a str,
    pub user: &'a str,
    pub plugin: bool,
    pub list_probe: bool,
    pub paid_beside_free: bool,
    pub own_free: bool,
}
#[derive(Default)]
pub struct Options<'a> {
    pub allowance: Option<&'a Allowance>,
    pub spend_credits: bool,
    pub ordered_or_drain: bool,
    pub limit_rest_off: bool,
    pub no_fail_rest: bool,
    pub rest_cap: Option<Duration>,
    pub quota_rest: Option<Duration>,
    pub context: u64,
    pub tokens: u64,
    /// The request adapter knows whether this is a turn the Antigravity
    /// service can reject because of its system prompt.
    pub antigravity_turn: bool,
    /// Preserve the shared pool marker before rewriting an OpenRouter error.
    pub shared_pool: bool,
    pub offline: bool,
    pub overload_jitter: Option<f64>,
    pub again: u32,
}
pub struct Reply<'a> {
    pub status: u16,
    pub headers: &'a HeaderMap,
    pub body: &'a [u8],
    pub now: Timestamp,
}
#[derive(Debug, Clone)]
pub struct Decision {
    pub class: FailureClass,
    pub reason: Reason,
    pub status: u16,
    pub message: String,
    pub rest: Option<Rest>,
    pub retryable: bool,
    pub passing: Option<Duration>,
    /// Eligible for a fresh round after all available members have failed.
    pub busy: bool,
    pub retired: bool,
    pub walled: bool,
    pub plain: Option<String>,
    pub shared_pool: bool,
    /// The gateway may narrow this quota rest once a pooled reading arrives.
    pub no_allowance_reading: bool,
    /// True when the caller can pay for a fresh Codex attempt from credits.
    pub credits_again: bool,
    /// A future time was explicitly supplied even if local backoff wins.
    pub vendor_said_when: bool,
    pub late_rests: bool,
}
#[derive(Clone)]
pub struct Rest {
    pub key: String,
    pub model: String,
    pub reason: Reason,
    pub status: u16,
    pub by: By,
    pub until: Timestamp,
    pub failures: u32,
    pub vendor_time: bool,
    pub message: String,
    /// Validated Google verification URL, including the original query. Never logged.
    pub link: Option<String>,
    pub remote: bool,
    pub probe: Option<Timestamp>,
    pub first: bool,
    pub ask_at: Option<Timestamp>,
    pub agent: String,
    pub user: String,
    pub(crate) window_scope: Option<std::sync::Weak<()>>,
    pub(crate) counted: Vec<(String, u32)>,
    pub(crate) step: usize,
    pub(crate) probing: bool,
    /// The vendor's list answered lately, yet requests still fail. Leave the
    /// key alone until one goes through.
    pub(crate) probe_spent: bool,
}
impl std::fmt::Debug for Rest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Rest")
            .field("scope", &self.scope())
            .field("reason", &self.reason)
            .field("status", &self.status)
            .field("by", &self.by)
            .field("until", &self.until)
            .field("failures", &self.failures)
            .finish_non_exhaustive()
    }
}
impl Rest {
    pub fn scope(&self) -> Scope {
        if self.model.is_empty() {
            Scope::Account
        } else {
            Scope::Model
        }
    }
    pub fn asks_at(&self, now: Timestamp) -> Timestamp {
        if self.first {
            now
        } else {
            self.ask_at.unwrap_or(self.until).min(self.until)
        }
    }
    /// Ordinary backoff changes rank only. A guessed reset allows one immediate probe.
    pub fn delays_probe(&self, agent: &str, now: Timestamp) -> bool {
        if self.remote || self.asks_at(now) <= now {
            return false;
        }
        if self.vendor_timed() || self.reason == Reason::Overloaded {
            return true;
        }
        matches!(self.reason, Reason::Quota | Reason::Credit)
            && matches!(self.status, 402 | 429)
            && !self.message.is_empty()
            && match agent {
                "" => true,
                "copilot" => self.status == 402,
                "gemini" | "antigravity" => self.by == By::Window,
                _ => false,
            }
    }
    pub fn vendor_timed(&self) -> bool {
        !self.remote
            && self.status == 429
            && matches!(self.by, By::RetryAfter | By::Resets)
            && matches!(self.reason, Reason::Rate | Reason::Credit | Reason::Quota)
    }
}
mod timing;
mod timing_words;
pub use timing::{
    cap_retry_after, held_clock, next_reset, resets_at, retry_after, token_floor, with_token_floor,
};
