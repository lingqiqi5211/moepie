//! Post-guard adapters. The dispatcher supplies the decoded, bounded body and
//! runs synchronous store operations on a blocking worker. No route registration.
pub mod disabled;
pub mod info;
pub mod limit;
pub mod models;
pub mod quotas;
pub mod usage;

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
    fn held(self) -> Option<&'a Identity> {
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
