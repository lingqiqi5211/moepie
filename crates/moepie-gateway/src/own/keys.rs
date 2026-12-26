//! The outer guard has already checked peer, host, sharing and credentials.
//! Native administration is separate from delegated issuing, even on loopback.
use super::{Call, duration, forbidden, unavailable};
use axum::{
    Json,
    http::{StatusCode, uri::Authority},
    response::{IntoResponse, Response},
};
use moepie_core::{
    access::{
        AccountRef, Accounts, Credential, Edit, Error, Identity, Issue, Key, KeyStore, MAX_TTL,
    },
    clock::Timestamp,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{net::IpAddr, time::Duration};

pub struct Data<'a> {
    pub store: &'a KeyStore,
    pub now: Timestamp,
    pub accounts: &'a [AccountRef<'a>],
}
fn native(call: Call<'_>) -> bool {
    if !call.local || call.who.is_some() || call.browser() {
        return false;
    }
    let host = call
        .request
        .uri()
        .authority()
        .cloned()
        .or_else(|| call.header("host").parse::<Authority>().ok());
    host.is_some_and(|h| {
        let host = h.host();
        !h.as_str().contains('@')
            && (host.eq_ignore_ascii_case("localhost")
                || host
                    .trim_matches(['[', ']'])
                    .parse::<IpAddr>()
                    .is_ok_and(|ip| ip.to_canonical().is_loopback()))
    })
}
pub(super) fn issuer(c: Call<'_>) -> bool {
    c.who.map_or_else(
        || native(c),
        |k| k.issues && !k.browser && k.issuer.is_none(),
    )
}
fn invalid() -> Response {
    crate::error(StatusCode::BAD_REQUEST, "invalid gateway key request")
}
pub(super) fn oversized(c: Call<'_>) -> Option<Response> {
    (c.request.body().len() > 1 << 20)
        .then(|| crate::error(StatusCode::PAYLOAD_TOO_LARGE, "key request exceeds 1 MiB"))
}
fn fields(k: &Key) -> Value {
    let mut v = json!({"id":k.id,"name":k.name,"expires":k.expires.map(|t|t.to_string())});
    if !k.models.is_empty() {
        v["models"] = json!(k.models)
    }
    if !k.accounts.is_empty() {
        v["accounts"] = json!(k.accounts)
    }
    if let Some(limit) = k.limits.as_slice().first() {
        let mut cap = json!(limit);
        if let Some(obj) = cap.as_object_mut() {
            obj.retain(|_, v| v.as_f64() != Some(0.) && v != false);
        }
        v["limit"] = cap;
    }
    v
}
fn created(k: Credential) -> Response {
    let mut v = fields(&k.key);
    v["key"] = json!(k.secret());
    if !k.key.issuer.is_empty() {
        v["issuer"] = json!(k.key.issuer)
    }
    (
        StatusCode::CREATED,
        [("cache-control", "no-store")],
        Json(v),
    )
        .into_response()
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct Input {
    name: String,
    ttl: Value,
    models: Option<Vec<String>>,
    accounts: Option<Vec<String>>,
    tokens: i64,
    cost: f64,
}
fn ttl(raw: &Value) -> Option<Duration> {
    match raw {
        Value::String(s) => duration(s.trim()),
        _ => Duration::try_from_secs_f64(raw.as_f64()?)
            .ok()
            .filter(|d| *d <= MAX_TTL),
    }
}
fn create(data: &Data<'_>, who: Option<&Identity>, input: Input, lifetime: Duration) -> Response {
    let Ok(accounts) = Accounts::resolve(&input.accounts.unwrap_or_default(), data.accounts) else {
        return invalid();
    };
    let req = Issue {
        name: input.name,
        ttl: lifetime,
        models: input.models.unwrap_or_default(),
        accounts,
        tokens: input.tokens,
        cost: input.cost,
    };
    match data.store.issue(who, req, data.now) {
        Ok(k) => created(k),
        Err(Error::Forbidden | Error::Invalid(_)) => invalid(),
        Err(_) => unavailable(),
    }
}
pub fn issue(call: Call<'_>, data: &Data<'_>) -> Response {
    if !issuer(call) {
        return forbidden();
    }
    if let Some(r) = oversized(call) {
        return r;
    }
    let Ok(input) = serde_json::from_slice::<Input>(call.request.body()) else {
        return invalid();
    };
    let Some(lifetime) = ttl(&input.ttl) else {
        return invalid();
    };
    create(data, call.who, input, lifetime)
}
/// Only the rule chooses the parent, label and maximum TTL. No request
/// field can select a different grant or cause a local anonymous fallback.
pub(super) fn exchange(
    call: Call<'_>,
    data: &Data<'_>,
    id: &str,
    name: String,
    cap: Duration,
) -> Response {
    let raw = call.request.body().trim_ascii();
    let mut lifetime = cap;
    let mut input = Input {
        name,
        ..Default::default()
    };
    if !raw.is_empty() {
        let Ok(Value::Object(mut map)) = serde_json::from_slice(raw) else {
            return invalid();
        };
        if let Some(raw) = map.remove("ttl") {
            let Some(asked) = ttl(&raw) else {
                return invalid();
            };
            lifetime = lifetime.min(asked);
        }
        if let Some(models) = map.remove("models") {
            let Ok(models) = serde_json::from_value(models) else {
                return invalid();
            };
            input.models = models;
        }
    }
    let parent = match data.store.copy(id) {
        Ok(p) => p,
        Err(Error::NotFound) => return invalid(),
        Err(_) => return unavailable(),
    };
    let who = match data.store.check(parent.secret(), data.now) {
        Ok(w) => w,
        Err(moepie_core::access::Denied::Unreadable) => return unavailable(),
        Err(_) => return invalid(),
    };
    create(data, Some(&who), input, lifetime)
}
pub fn list(call: Call<'_>, data: &Data<'_>) -> Response {
    if !issuer(call) {
        return forbidden();
    }
    let keys = match data.store.issued_by(call.who, data.now) {
        Ok(k) => k,
        Err(Error::Forbidden) => return forbidden(),
        Err(Error::Missing) if call.who.is_none() => Vec::new(),
        Err(_) => return unavailable(),
    };
    let rows: Vec<_> = keys
        .iter()
        .map(|k| {
            let mut v = fields(k);
            v["key"] = json!(k.masked);
            v["expired"] = json!(k.expires.is_some_and(|end| end <= data.now));
            v
        })
        .collect();
    ([("cache-control", "no-store")], Json(json!({"keys":rows}))).into_response()
}
pub fn revoke(call: Call<'_>, data: &Data<'_>, id: &str) -> Response {
    if !issuer(call) {
        return forbidden();
    }
    match data.store.revoke_issued(id, call.who, data.now) {
        Ok(()) => Json(json!({"revoked":id})).into_response(),
        Err(Error::NotFound | Error::Missing) => {
            crate::error(StatusCode::NOT_FOUND, "issued key not found")
        }
        Err(Error::Forbidden) => forbidden(),
        Err(_) => unavailable(),
    }
}
/// For the local administration adapter only. No additional HTTP verbs.
pub fn edit(call: Call<'_>, data: &Data<'_>, id: &str, revision: &str, change: Edit) -> Response {
    if !native(call) {
        return forbidden();
    }
    match data.store.edit(id, revision, change, data.now) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(Error::Conflict) => crate::error(StatusCode::CONFLICT, "key list changed"),
        Err(Error::Invalid(_) | Error::NotFound | Error::Forbidden) => invalid(),
        Err(_) => unavailable(),
    }
}
