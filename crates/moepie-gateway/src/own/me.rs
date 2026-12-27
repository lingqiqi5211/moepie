//! Public static shell and the private, key-scoped data behind it.
use super::{Call, Time, forbidden, limit, models::Inventory, unavailable};
use axum::{
    Json,
    http::{HeaderValue, StatusCode},
    response::{IntoResponse, Response},
};
use moepie_core::usage::{Dimension, Error, Filter, Ledger, Page, Totals};
use serde_json::{Value, json};
use std::cmp::Reverse;

pub fn page() -> Response {
    ([("content-type","text/html; charset=utf-8"),("content-security-policy","default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; connect-src 'self'; img-src data:; base-uri 'none'; form-action 'none'; frame-ancestors 'none'"),("x-frame-options","DENY"),("x-content-type-options","nosniff"),("referrer-policy","no-referrer"),("cache-control","no-cache")],include_str!("keypage.html")).into_response()
}
pub struct Data<'a> {
    pub ledger: &'a dyn Ledger,
    pub limiter: Option<&'a dyn limit::Balances>,
    pub inventory: &'a Inventory<'a>,
    pub time: Time<'a>,
    pub version: &'a str,
}
fn totals(t: &Totals) -> Value {
    json!({"calls":t.requests,"errors":t.errors,"input":t.input,"output":t.output,"cache_read":t.cache_read,"cache_write":t.cache_write,"cost":t.cost_usd.unwrap_or_default(),"unpriced":t.unpriced})
}
fn top(ledger: &dyn Ledger, filter: &Filter) -> Result<Vec<Value>, Error> {
    let mut page = Page {
        cursor: None,
        limit: 500,
    };
    let mut best = vec![];
    loop {
        let report = ledger.groups(filter, Dimension::Model, &page)?;
        best.extend(report.groups);
        best.sort_by_key(|g| {
            let t = &g.totals;
            (
                Reverse(t.input + t.output + t.cache_read + t.cache_write),
                Reverse(t.requests),
                g.value.clone(),
            )
        });
        best.truncate(8);
        let Some(cursor) = report.next_cursor else {
            break;
        };
        page.cursor = Some(cursor);
    }
    Ok(best
        .into_iter()
        .map(|g| {
            let mut row = totals(&g.totals);
            row["id"] = json!(g.value.unwrap_or_default());
            row
        })
        .collect())
}
fn info(call: Call<'_>, data: &Data<'_>) -> Result<Response, Error> {
    if let Some(reply) = bad_query(call) {
        return Ok(reply);
    }
    let Some(who) = call
        .who
        .filter(|w| !w.key_id.is_empty() && w.key_id != "none")
    else {
        return Ok(no_key());
    };
    if !call.allowed() {
        return Ok(forbidden());
    }
    let t = data.time;
    let mut balance = limit::balance(Some(who), data.limiter, t, false)?;
    let limits = balance
        .get_mut("limits")
        .map(Value::take)
        .unwrap_or_else(|| json!([]));
    let mut usage = json!({});
    let mut models = vec![];
    for (p, days) in [("today", 1), ("7d", 7), ("30d", 30)] {
        let mut f = Filter::calendar(t.now, days, t.zone)?;
        f.caller_key_id = Some(who.key_id.clone());
        usage[p] = totals(&data.ledger.totals(&f)?);
        if days == 30 {
            models = top(data.ledger, &f)?
        }
    }
    let inv = data.inventory;
    let entries = if who.read_only {
        Vec::new()
    } else {
        inv.shown(Call { agent: "", ..call })
    };
    let labels = inv.preferences.labels("", &entries);
    let shown: Vec<_> = entries
        .iter()
        .zip(labels)
        .map(|(e, label)| json!({"id":e.id,"label":label}))
        .collect();
    let mut out = json!({"name":who.key_name,"readOnly":who.read_only,"limits":limits,"usage":usage,"topModels":models,"models":shown,"version":data.version});
    if who.read_only {
        out["tiers"] = json!({});
    }
    Ok(Json(out).into_response())
}
pub(super) fn bad_query(call: Call<'_>) -> Option<Response> {
    let raw = call.request.uri().query().unwrap_or_default();
    url::form_urlencoded::parse(raw.as_bytes())
        .any(|(k, _)| k == "key")
        .then(|| crate::error(StatusCode::BAD_REQUEST, "send the gateway key in a header"))
}
pub(super) fn no_key() -> Response {
    let mut response = crate::error(StatusCode::UNAUTHORIZED, "enabled gateway key required");
    response
        .headers_mut()
        .insert("cache-control", HeaderValue::from_static("no-store"));
    response
}
pub fn get(call: Call<'_>, data: &Data<'_>) -> Response {
    let mut out = info(call, data).unwrap_or_else(|_| unavailable());
    out.headers_mut()
        .insert("cache-control", HeaderValue::from_static("no-store"));
    out
}
