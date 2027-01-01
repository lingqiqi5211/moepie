//! Listener-owned trace and active calls. Pass only resolved model/provider names,
//! normalized agent/kind labels and opaque IDs. Never pass raw headers or errors.
mod store;
mod view;
use moepie_core::access::Identity;
use moepie_core::routes::{Seat, Skipped};
use moepie_protocol::Protocol;
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
pub use store::{Request, Trace};
pub use view::{Active, Busy, Latest, RouteTry, SessionRoute, Snapshot};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    Local,
    Proxied,
    Remote,
    Shared,
}
#[derive(Clone, Copy)]
pub struct Reader<'a> {
    pub origin: Origin,
    pub who: Option<&'a Identity>,
}
#[derive(Debug, PartialEq, Eq)]
pub enum Denied {
    Forbidden,
    Restricted,
    MissingSession,
}

#[derive(Default)]
pub struct Start<'a> {
    pub agent: &'a str,
    pub session: &'a str,
    pub key_id: &'a str,
    pub model: &'a str,
    pub kind: &'a str,
    pub folder: &'a str,
    pub effort: &'a str,
    pub tier: &'a str,
}
#[derive(Default)]
pub struct Plan {
    pub group: String,
    pub rule: usize,
    pub order: Vec<Lane>,
    pub left: Vec<Lane>,
}
#[derive(Clone, Debug, Default, Serialize)]
pub struct Lane {
    id: String,
    pub provider: String,
    pub model: String,
    pub effort: String,
    pub tier: String,
    pub rank: usize,
    pub soon: Vec<Option<String>>,
    pub lapse: Option<String>,
    pub skip: Option<Skip>,
    pub known: bool,
    pub used: f64,
    #[serde(flatten)]
    pub count: Option<Count>,
}
#[derive(Clone, Debug, Serialize)]
pub struct Count {
    pub amount: f64,
    pub limit: f64,
    pub unit: String,
}
impl Lane {
    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn weighed(mut self, seat: &Seat, count: (f64, f64, &str)) -> Self {
        self.known = seat.known;
        self.used = seat.used;
        self.soon = seat.soon.iter().map(|t| t.map(|v| v.to_string())).collect();
        self.lapse = seat.lapse.map(|v| v.to_string());
        let (amount, limit, unit) = count;
        self.count = (limit > 0.).then(|| Count {
            amount,
            limit,
            unit: unit.into(),
        });
        self
    }
    pub fn skipped(row: &Skipped) -> Self {
        let mut lane = Self::new(&row.member.provider, &row.member.model, &row.key);
        lane.skip = Some(Self::reason(row.reason));
        lane
    }
    pub(crate) fn reason(reason: moepie_core::routes::Skip) -> Skip {
        use moepie_core::routes::Skip as Reason;
        match reason {
            Reason::Held => Skip::Held,
            Reason::Capped => Skip::Capped,
            Reason::Disabled => Skip::Disabled,
            Reason::Unlisted => Skip::Unlisted,
            Reason::Planless => Skip::Planless,
            Reason::Unavailable => Skip::Unavailable,
            Reason::Paused => Skip::Paused,
            Reason::Cooling => Skip::Cooling,
        }
    }
    pub fn new(provider: &str, model: &str, key: &str) -> Self {
        Self {
            id: format!("{:x}", Sha256::digest(key)),
            provider: provider.into(),
            model: model.into(),
            ..Self::default()
        }
    }
}
#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Skip {
    Held,
    Capped,
    Disabled,
    Unlisted,
    Planless,
    Unavailable,
    Paused,
    Cooling,
    Busy,
    Budget,
    Exhausted,
    Unsupported,
    Context,
    Refused,
    Offline,
    Unreadable,
}
#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Failure {
    Http,
    Transport,
    Offline,
    Refused,
    Slow,
    Cut,
    Empty,
    Looped,
    Gone,
    Panic,
    Body,
    Unknown,
    Total,
    NoRoute,
}
#[derive(Clone, Debug, Default, Serialize)]
pub struct ResultInfo {
    pub status: u16,
    pub fail: Option<Failure>,
    pub served: String,
    pub tier_served: String,
    pub ttft: u64,
    pub queued: u64,
    pub rested: bool,
}
#[derive(Clone, Debug, Serialize)]
pub struct Attempt {
    #[serde(flatten)]
    pub lane: Lane,
    pub start: String,
    pub done: bool,
    pub ms: u64,
    #[serde(flatten)]
    pub result: ResultInfo,
}
/// Pricing inputs only. The final tier is the current prompt when it has
/// non-cache input or output. No caller, account, response or credential data.
#[derive(Clone, Debug, Serialize)]
pub struct RouteUsage {
    pub provider: String,
    pub model: String,
    #[serde(rename = "in")]
    pub input: i64,
    #[serde(rename = "out")]
    pub output: i64,
    #[serde(skip_serializing_if = "zero")]
    pub cache_read: i64,
    #[serde(skip_serializing_if = "zero")]
    pub cache_write: i64,
    #[serde(skip_serializing_if = "zero")]
    pub reasoning: i64,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub cache_unknown: bool,
}
fn zero(n: &i64) -> bool {
    *n == 0
}
#[derive(Clone, Debug, Default, Serialize)]
pub struct Route {
    pub id: u64,
    pub seq: u64,
    pub time: String,
    pub agent: String,
    pub kind: String,
    pub folder: String,
    pub model: String,
    pub effort: String,
    pub tier: String,
    pub group: String,
    pub rule: usize,
    pub provider: String,
    pub phase: String,
    pub order: Vec<Lane>,
    pub left: Vec<Lane>,
    pub tries: Vec<Attempt>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub usage: Vec<RouteUsage>,
    pub done: bool,
    pub ms: u64,
    #[serde(flatten)]
    pub result: ResultInfo,
}
#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct Totals {
    pub requests: u64,
    pub rerouted: u64,
    pub errors: u64,
}

/// Consume already parsed wire fields. Do not rescan a successful stream.
fn tier(v: &Value) -> &str {
    tier_word(v.as_str().unwrap_or_default())
}
fn tier_word(s: &str) -> &str {
    let s = s.trim();
    if s.len() <= 32 { s } else { "" }
}
pub(crate) fn tier_fields<'a>(protocol: Protocol, speed: &str, service_tier: &'a str) -> &'a str {
    match protocol {
        Protocol::Gemini => "",
        Protocol::Messages if speed == "fast" => "fast",
        _ => tier_word(service_tier),
    }
}
pub fn body_tier(protocol: Protocol, body: &Value) -> &str {
    tier_fields(
        protocol,
        body["speed"].as_str().unwrap_or_default(),
        body["service_tier"].as_str().unwrap_or_default(),
    )
}
/// The sender identifies the account backend. Never substitute the requested tier.
pub fn served_tier(event: &Value, codex: bool) -> &str {
    normalize_served_tier(reported_tier(event), codex)
}

pub(crate) fn reported_tier(event: &Value) -> &str {
    [
        event,
        &event["response"],
        &event["usage"],
        &event["message"]["usage"],
    ]
    .into_iter()
    .map(|v| tier(&v["service_tier"]))
    .find(|s| !s.is_empty())
    .unwrap_or_default()
}

pub(crate) fn normalize_served_tier(value: &str, codex: bool) -> &str {
    if codex && matches!(value, "auto" | "default") {
        ""
    } else {
        value
    }
}

pub(crate) fn buffered_tier(body: &[u8], codex: bool) -> String {
    use moepie_protocol::sse;
    if let Ok(event) = serde_json::from_slice(body) {
        return served_tier(&event, codex).to_owned();
    }
    let mut last = String::new();
    sse::records(body, |raw| {
        let event = sse::event(raw, sse::Format::Lines);
        if let Ok(value) = serde_json::from_slice(&event.data) {
            let tier = reported_tier(&value);
            if !tier.is_empty() {
                tier.clone_into(&mut last);
            }
        }
        false
    });
    normalize_served_tier(&last, codex).to_owned()
}

pub fn short_folder(path: &str) -> String {
    let mut parts = path
        .trim()
        .split(['/', '\\'])
        .filter(|s| !s.is_empty())
        .peekable();
    if parts
        .peek()
        .is_some_and(|p| p.len() == 2 && p.ends_with(':'))
    {
        parts.next();
    }
    let (mut before, mut last) = ("", "");
    for part in parts {
        (before, last) = (last, part);
    }
    if before.is_empty() {
        last.into()
    } else {
        format!("{before}/{last}")
    }
}
