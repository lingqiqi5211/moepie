//! Post-guard adapters. The dispatcher supplies the decoded, bounded body and
//! runs synchronous store operations on a blocking worker.
pub(crate) mod accounts;
pub mod disabled;
pub mod info;
pub mod keys;
pub mod limit;
pub mod me;
pub mod models;
pub mod oidc;
pub mod quotas;
pub mod usage;
pub(crate) mod wire;

use axum::{
    Json,
    http::{Request, StatusCode},
    response::{IntoResponse, Response},
};
use moepie_core::{
    access::Identity,
    clock::{TimeZone, Timestamp},
};
use serde_json::json;
use url::form_urlencoded;

#[derive(Clone, Copy)]
pub struct Call<'a> {
    pub request: &'a Request<&'a [u8]>,
    pub local: bool,
    pub who: Option<&'a Identity>,
    pub agent: &'a str,
}
impl<'a> Call<'a> {
    pub fn authenticated(request: &'a Request<&'a [u8]>, caller: &'a crate::guard::Caller) -> Self {
        Self {
            request,
            local: caller.local,
            who: caller.who.as_deref(),
            agent: &caller.agent,
        }
    }
    pub fn allowed(self) -> bool {
        self.who.map_or(self.local, |id| !id.browser)
    }
    pub(crate) fn held(self) -> Option<&'a Identity> {
        self.who.filter(|id| id.limited() || id.restricted())
    }
    fn browser(self) -> bool {
        let h = self.request.headers();
        h.contains_key("origin")
            || h.keys().any(|k| k.as_str().starts_with("sec-fetch-"))
            || h.get("user-agent")
                .is_some_and(|v| v.as_bytes().starts_with(b"Mozilla/"))
    }
    pub(crate) fn query(self, key: &str) -> String {
        form_urlencoded::parse(self.request.uri().query().unwrap_or_default().as_bytes())
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.into_owned())
            .unwrap_or_default()
    }
    fn header(self, key: &str) -> &'a str {
        self.request
            .headers()
            .get(key)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
    }
}
#[derive(Clone, Copy)]
pub struct Time<'a> {
    pub now: Timestamp,
    pub zone: &'a TimeZone,
}

use std::time::Duration;

fn duration(raw: &str) -> Option<Duration> {
    let mut rest = raw.strip_prefix('+').unwrap_or(raw);
    let mut seconds = 0.;
    while !rest.is_empty() {
        let end = rest.find(|c: char| !c.is_ascii_digit() && c != '.')?;
        let n = rest[..end].parse::<f64>().ok()?;
        let (unit, factor) = [
            ("ns", 1e-9),
            ("us", 1e-6),
            ("µs", 1e-6),
            ("μs", 1e-6),
            ("ms", 0.001),
            ("s", 1.),
            ("m", 60.),
            ("h", 3600.),
        ]
        .into_iter()
        .find(|(unit, _)| rest[end..].starts_with(unit))?;
        seconds += n * factor;
        rest = &rest[end + unit.len()..];
    }
    let d = Duration::try_from_secs_f64(seconds).ok()?;
    (!d.is_zero() && d.as_nanos() <= i64::MAX as u128).then_some(d)
}

pub(crate) fn forbidden() -> Response {
    crate::error(StatusCode::FORBIDDEN, "gateway access denied")
}
fn held_error(message: &'static str) -> Response {
    (StatusCode::FORBIDDEN, Json(json!({"error":{"message":message,"type":"permission_error","code":"gateway_key_held"}}))).into_response()
}
fn unavailable() -> Response {
    crate::error(
        StatusCode::SERVICE_UNAVAILABLE,
        "gateway storage unavailable",
    )
}
