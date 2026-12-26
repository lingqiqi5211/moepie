use super::{Call, Time, forbidden, unavailable};
use axum::{
    Json,
    http::{Method, StatusCode},
    response::{IntoResponse, Response},
};
use moepie_core::{
    access::Identity,
    budget::{Account, Denied, Estimate, Limiter, Reservation, Scope, Status},
    usage::Error,
};
use moepie_protocol::Protocol;
use serde_json::{Value, json};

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
    limiter: Option<&Limiter<'_>>,
    time: Time<'_>,
) -> Result<Value, Error> {
    let mut out = json!({"limited":false,"key":""});
    let Some(id) = who else { return Ok(out) };
    out["key"] = json!(id.key_name);
    if let Some(end) = id.expires {
        out["expires"] = json!(end.to_string())
    }
    for (i, a) in accounts(id).enumerate() {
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
pub fn get(call: Call<'_>, limiter: Option<&Limiter<'_>>, time: Time<'_>) -> Response {
    if !call.allowed() {
        return forbidden();
    }
    balance(call.who, limiter, time).map_or_else(|_| unavailable(), |out| Json(out).into_response())
}
pub fn gemini_model(path: &str) -> Option<&str> {
    let (model, _) = path.strip_prefix("/v1beta/models/")?.rsplit_once(':')?;
    (!model.is_empty()).then_some(model)
}
fn applies(call: Call<'_>) -> bool {
    let path = call.request.uri().path();
    call.request.method() == Method::POST
        && !path.starts_with("/_magpie/")
        && !path.starts_with("/mcp/")
        && !path.ends_with("/count_tokens")
        && path != "/v1/magpie/keys"
}
pub struct Refusal {
    pub reply: Response,
    pub error_type: &'static str,
}
fn refusal(err: Denied, time: Time<'_>, protocol: Protocol) -> Box<Refusal> {
    let (mut reply, error_type) = match err {
        Denied::Exhausted { status, .. } => {
            let mut r = crate::failure(
                StatusCode::TOO_MANY_REQUESTS,
                "gateway key limit reached",
                protocol,
            );
            r.headers_mut()
                .insert("retry-after", status.retry_after(time.now).into());
            r.headers_mut().insert(
                "x-magpie-limit-reset",
                status.window.reset.to_string().parse().expect("RFC3339"),
            );
            (r, "gateway_key_limit")
        }
        Denied::Unavailable(_) => (
            crate::failure(
                StatusCode::SERVICE_UNAVAILABLE,
                "gateway key limit unavailable",
                protocol,
            ),
            "gateway_key_limit_off",
        ),
    };
    reply.headers_mut().insert(
        "x-should-retry",
        axum::http::HeaderValue::from_static("false"),
    );
    Box::new(Refusal { reply, error_type })
}
/// Supply parsed model and price targets. Keep the reservation until final settlement.
pub fn reserve<'a>(
    call: Call<'_>,
    limiter: Option<&'a Limiter<'_>>,
    estimate: Estimate<'_>,
    time: Time<'_>,
    protocol: Protocol,
) -> Result<Option<Reservation<'a>>, Box<Refusal>> {
    let Some(who) = call.who.filter(|id| id.limited() && applies(call)) else {
        return Ok(None);
    };
    let model = if estimate.model.is_empty() {
        gemini_model(call.request.uri().path()).unwrap_or_default()
    } else {
        estimate.model
    };
    let input = Estimate {
        body_bytes: call.request.body().len() as i64,
        model,
        ..estimate
    };
    let checks: Vec<_> = accounts(who).collect();
    limiter
        .ok_or(Denied::Unavailable(Error::Stopped))
        .and_then(|l| l.reserve(Ok(&checks), input, time.now, time.zone))
        .map(Some)
        .map_err(|e| refusal(e, time, protocol))
}
