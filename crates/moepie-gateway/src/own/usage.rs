//! Apply caller scope in SQL before computing facets or totals.
mod chart;
mod filter;
mod groups;
mod page;
mod sum;
mod summary;
use super::{Call, Time, forbidden, held_error, unavailable};
use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use filter::Query;
use moepie_core::{
    clock::Timestamp,
    usage::{self, SqliteLedger, UsageNames},
};
use serde_json::json;

pub use summary::Provider;
pub struct Data<'a> {
    pub ledger: Option<&'a SqliteLedger>,
    pub time: Time<'a>,
    pub names: &'a dyn UsageNames,
    pub path: &'a str,
    pub keys: &'a [(String, String)],
}
impl Data<'_> {
    fn read(&self, q: &Query<'_>) -> Result<page::Report, usage::Error> {
        let mut report = page::Report::default();
        if let Some(ledger) = self.ledger {
            ledger.visit_requests(&q.filter, |at, row| report.add(at, &row, q, self))?;
        }
        Ok(report)
    }
}
pub fn requests(call: Call<'_>, data: &Data<'_>) -> Response {
    if !call.allowed() {
        return forbidden();
    }
    let Ok(q) = Query::new(call, data.time, false) else {
        return unavailable();
    };
    match data.read(&q).and_then(|report| report.page(&q, data)) {
        Ok(value) => Json(value).into_response(),
        Err(_) => unavailable(),
    }
}
pub fn summary(call: Call<'_>, data: &Data<'_>) -> Response {
    summary_with_providers(call, data, &[])
}
pub fn summary_with_providers(
    call: Call<'_>,
    data: &Data<'_>,
    providers: &[Provider<'_>],
) -> Response {
    if !call.allowed() {
        return forbidden();
    }
    if call.held().is_some() {
        return held_error(
            "this gateway key can only see its own calls at GET /v1/magpie/usage/requests",
        );
    }
    let Ok(q) = Query::new(call, data.time, true) else {
        return unavailable();
    };
    match data
        .read(&q)
        .and_then(|report| report.summary(&q, data, providers))
    {
        Ok(value) => Json(value).into_response(),
        Err(_) => unavailable(),
    }
}
fn invalid(f: usage::IngestFault) -> Response {
    // Never reflect arbitrary JSON field names or parser fragments.
    let field = match f.field.as_str() {
        k @ ("body" | "record" | "t" | "agent" | "provider" | "model" | "in" | "out"
        | "cache_read" | "cache_write" | "cache_write_1h" | "reasoning" | "ms" | "ttft_ms"
        | "first_text_ms" | "flow_ms" | "status" | "rid" | "cost" | "effort" | "session"
        | "err" | "callerKeyId" | "source") => k,
        _ => "record",
    };
    let mut error = json!({"type":"invalid_request_error","param":field,"message":format!("record {}: {field}: invalid usage data",f.index)});
    if f.index >= 0 {
        error["index"] = json!(f.index)
    }
    (StatusCode::BAD_REQUEST, Json(json!({"error":error}))).into_response()
}
pub fn ingest(call: Call<'_>, ledger: &SqliteLedger, now: Timestamp) -> Response {
    ingest_into(call, Some(ledger), now)
}
pub(super) fn ingest_check(call: Call<'_>) -> Option<Response> {
    if !call.allowed() || call.held().is_some() || call.browser() && call.who.is_none() {
        return Some(forbidden());
    }
    let mut content = call.header("content-type").split(';');
    if call
        .request
        .headers()
        .get_all("content-type")
        .iter()
        .count()
        != 1
        || !content
            .next()
            .unwrap_or_default()
            .trim()
            .eq_ignore_ascii_case("application/json")
        || content.any(|s| {
            !s.trim().is_empty()
                && !s
                    .split_once('=')
                    .is_some_and(|(k, v)| !k.trim().is_empty() && !v.trim().is_empty())
        })
    {
        return Some(crate::error(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "expected application/json",
        ));
    }
    None
}
pub(super) fn ingest_into(
    call: Call<'_>,
    ledger: Option<&SqliteLedger>,
    now: Timestamp,
) -> Response {
    if let Some(response) = ingest_check(call) {
        return response;
    }
    let body = call.request.body();
    if body.len() > usage::MAX_REPORT_BYTES {
        return crate::error(StatusCode::PAYLOAD_TOO_LARGE, "usage body exceeds 32 MiB");
    }
    let batch = match usage::parse_reported(body, now) {
        Ok(b) => b,
        Err(f) => return invalid(f),
    };
    match ledger
        .ok_or(usage::Error::Stopped)
        .and_then(|db| db.ingest_reported(batch))
    {
        Ok(result) => Json(result).into_response(),
        Err(_) => crate::error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "usage could not be written",
        ),
    }
}
