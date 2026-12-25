//! Listener-owned trace and active calls. Pass only resolved model/provider names,
//! normalized agent/kind labels and opaque IDs. Never pass raw headers or errors.
mod store;
mod view;
use moepie_core::access::Identity;
use serde::Serialize;
use sha2::{Digest, Sha256};
pub use store::{Request, Trace};
pub use view::{Active, Busy, Latest, Snapshot};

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
    pub id: String,
    pub provider: String,
    pub model: String,
    pub effort: String,
    pub tier: String,
    pub rank: usize,
    pub soon: Vec<Option<String>>,
    pub lapse: Option<String>,
    pub skip: Option<Skip>,
}
impl Lane {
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
