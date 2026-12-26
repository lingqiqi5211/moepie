use super::{Call, Time, forbidden, unavailable};
use axum::{
    Json,
    response::{IntoResponse, Response},
};
use moepie_core::{
    access::Identity,
    budget::{Account, Limiter, Scope, Status},
    usage::Error,
};
use serde_json::{Value, json};

pub trait Balances {
    fn status(
        &self,
        account: Account<'_>,
        now: moepie_core::clock::Timestamp,
        zone: &moepie_core::clock::TimeZone,
    ) -> Result<Vec<Status>, Error>;
}
impl Balances for Limiter<'_> {
    fn status(
        &self,
        account: Account<'_>,
        now: moepie_core::clock::Timestamp,
        zone: &moepie_core::clock::TimeZone,
    ) -> Result<Vec<Status>, Error> {
        self.status(account, now, zone)
    }
}
impl Balances for moepie_core::usage::SqliteLedger {
    fn status(
        &self,
        account: Account<'_>,
        now: moepie_core::clock::Timestamp,
        zone: &moepie_core::clock::TimeZone,
    ) -> Result<Vec<Status>, Error> {
        self.budget_status(account, now, zone)
    }
}
fn accounts(who: &Identity) -> impl Iterator<Item = Account<'_>> {
    std::iter::once(Account {
        scope: Scope::Key,
        id: &who.key_id,
        limits: &who.limits,
    })
    .chain(who.issuer.iter().map(|i| Account {
        scope: Scope::Key,
        id: &i.key_id,
        limits: &i.limits,
    }))
}
fn window(s: &Status) -> Value {
    let cap = s.limit;
    let mut out = json!({"period":cap.period,"start":s.window.start.to_string(),"reset":s.window.reset.to_string(),"calls":s.calls,"tokens":s.tokens,"cost":s.cost,"tokensLeft":s.tokens_left(),"costLeft":s.cost_left(),"spent":s.spent()});
    for (key, value) in [
        ("days", json!(cap.days)),
        ("hours", json!(cap.hours)),
        ("tokenLimit", json!(cap.tokens)),
        ("costLimit", json!(cap.cost)),
        ("unpriced", json!(s.unpriced)),
        ("inFlight", json!(s.in_flight)),
        ("reserved", json!(s.reserved)),
        ("reservedCost", json!(s.reserved_cost)),
    ] {
        if value.as_f64() != Some(0.) {
            out[key] = value
        }
    }
    if cap.cache_reads {
        out["cacheReads"] = json!(true)
    }
    out
}
pub(super) fn balance(
    who: Option<&Identity>,
    limiter: Option<&dyn Balances>,
    time: Time<'_>,
    include_issuer: bool,
) -> Result<Value, Error> {
    let mut out = json!({"limited":false,"key":""});
    let Some(id) = who else { return Ok(out) };
    out["key"] = json!(id.key_name);
    if let Some(end) = id.expires {
        out["expires"] = json!(end.to_string())
    }
    for (i, a) in accounts(id)
        .take(1 + usize::from(include_issuer))
        .enumerate()
    {
        if a.limits.as_slice().is_empty() {
            continue;
        }
        let all = limiter
            .ok_or(Error::Stopped)?
            .status(a, time.now, time.zone)?;
        let list = Value::Array(all.iter().map(window).collect());
        if i == 0 {
            out["limited"] = json!(true);
            out["limits"] = list;
            out["limit"] = window(Status::binding(&all).ok_or(Error::Stopped)?);
        } else {
            out["issuerLimits"] = list
        }
    }
    Ok(out)
}
pub fn get(call: Call<'_>, limiter: Option<&dyn Balances>, time: Time<'_>) -> Response {
    if !call.allowed() {
        return forbidden();
    }
    balance(call.who, limiter, time, true)
        .map_or_else(|_| unavailable(), |out| Json(out).into_response())
}
