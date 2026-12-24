//! Facts for routing. The caller owns the clock, account identities and retry policy.
use crate::allowance::Allowance;
use jiff::Timestamp;
use reqwest::header::HeaderMap;
use std::{io, path::Path, time::Duration};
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Vendor {
    #[default]
    Other,
    Zhipu,
    DashScope,
    Copilot,
    Grok,
    Cline,
    Antigravity,
    Gemini,
    Claude,
    OpenRouter,
    WorkBuddy,
    Zcode,
    Nim,
    OpenCode,
    Codex,
    Remote,
}
/// `key` is a stable provider, provider#key-id or provider@account-id. Never a credential.
#[derive(Clone, Copy, Default)]
pub struct Target<'a> {
    pub key: &'a str,
    pub model: &'a str,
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
    pub retired: bool,
    pub walled: bool,
    pub plain: Option<String>,
    pub late_rests: bool,
}
#[derive(Debug, Clone)]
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
    pub remote: bool,
    pub probe: Option<Timestamp>,
    pub first: bool,
    pub ask_at: Option<Timestamp>,
    pub agent: String,
    pub user: String,
}
impl Rest {
    pub fn scope(&self) -> Scope {
        todo!()
    }
    pub fn asks_at(&self, _now: Timestamp) -> Timestamp {
        todo!()
    }
}
/// None means no failure was found in this body or SSE event.
pub fn classify(
    _target: Target<'_>,
    _reply: Reply<'_>,
    _options: &Options<'_>,
    _history: &RestTable,
) -> Option<Decision> {
    todo!()
}
pub fn retry_after(_headers: &HeaderMap, _now: Timestamp) -> Option<Duration> {
    todo!()
}
pub fn cap_retry_after(_headers: &mut HeaderMap, _seconds: u32, _now: Timestamp) {
    todo!()
}
pub fn token_floor(_message: &str) -> Option<u32> {
    todo!()
}
pub fn with_token_floor(_body: &[u8], _floor: u32) -> Option<Vec<u8>> {
    todo!()
}
#[derive(Default)]
pub struct RestTable {}
impl RestTable {
    pub fn record(&mut self, _rest: Rest, _now: Timestamp) {
        todo!()
    }
    pub fn get(&self, _key: &str, _now: Timestamp) -> Option<&Rest> {
        todo!()
    }
    pub fn lift(&mut self, _key: &str, _now: Timestamp) -> bool {
        todo!()
    }
    pub fn lift_all(&mut self, _key: &str, _now: Timestamp) -> usize {
        todo!()
    }
    pub fn renewed(&mut self, _agent: &str, _user: &str, _restarted: bool, _now: Timestamp) {
        todo!()
    }
    pub fn success(&mut self, _target: Target<'_>, _now: Timestamp) {
        todo!()
    }
    pub fn load(
        &mut self,
        _dir: &Path,
        _known: impl Fn(&str) -> bool,
        _now: Timestamp,
    ) -> io::Result<()> {
        todo!()
    }
    pub fn save(&self, _dir: &Path, _now: Timestamp) -> io::Result<()> {
        todo!()
    }
}
