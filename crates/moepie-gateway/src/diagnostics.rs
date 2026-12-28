//! Preserve the fields that guide client retries without relaying the entire
//! upstream error, response headers or a credential embedded in a message.
use std::time::Duration;

use axum::{
    http::{
        HeaderMap, HeaderValue, StatusCode,
        header::{CONTENT_TYPE, RETRY_AFTER},
    },
    response::Response,
};
use moepie_core::providers::{Provider, presets};
use moepie_protocol::reply::Error;
use serde_json::Value;

use crate::{ErrorDetail, error_kind};

const FALLBACK: &str = "provider rejected the request";
const ERROR_LIMIT: usize = 64 * 1024;

// A refusal of the provider's own response handle is the only reason
// to replay an incremental request with its full input.
pub(super) async fn previous(
    mut upstream: reqwest::Response,
    provider: &Provider,
) -> Option<crate::send::SendError> {
    let key = provider.key();
    let status = upstream.status();
    let delay = retry_after(upstream.headers(), key);
    let data = error_data(&mut upstream).await;
    let s = data.to_string().to_ascii_lowercase();
    if s.contains("previous_response") || s.contains("previousresponse") {
        return None;
    }
    Some(crate::send::SendError::Refusal(
        status,
        Box::new(visible(provider, filtered(&data, key, status), status)),
        delay,
    ))
}

pub(super) fn held(
    f: &crate::hold::Failure,
    provider: &Provider,
    client: moepie_protocol::Protocol,
) -> Response {
    let key = provider.key();
    let status = StatusCode::from_u16(f.effective_status).unwrap_or(StatusCode::BAD_GATEWAY);
    // Keep the native Chat scanner's size error for an in-band rejection.
    // HTTP failures retain their status even when the diagnostic is too long.
    if client == moepie_protocol::Protocol::Chat
        && f.kind == crate::hold::Failed::StreamError
        && f.body.len() > ERROR_LIMIT
    {
        let (status, detail) = failure(Error::Limit, provider, false);
        return crate::rejection(status, detail, client);
    }
    let data = if f.body.len() <= ERROR_LIMIT {
        parse_error(&f.body, &f.headers).or_else(|| {
            (f.kind == crate::hold::Failed::StreamError)
                .then(|| stream_detail(&f.body))
                .flatten()
        })
    } else {
        None
    };
    let data = data.unwrap_or_default();
    let mut detail = filtered(&data, key, status);
    if status == StatusCode::TOO_MANY_REQUESTS
        && crate::zen_free::is_free_limit_error(provider, &String::from_utf8_lossy(&f.body))
    {
        crate::zen_free::explain_free_limit(&mut detail);
    }
    let mut reply = reject(
        status,
        visible(provider, detail, status),
        retry_after(&f.headers, key),
        client,
    );
    if let Some(ms) = delay_header(&f.headers, key, "retry-after-ms") {
        reply.headers_mut().insert("retry-after-ms", ms);
    }
    if status == StatusCode::TOO_MANY_REQUESTS && !provider.hide_identity {
        reply
            .extensions_mut()
            .insert(ResetFields::read(error_fields(&data), key));
    }
    reply
}

// Keep only typed reset metadata. Never pass the original error or vendor
// headers around the credential and account visibility checks.
#[derive(Clone, Default)]
pub(super) struct ResetFields {
    pub codex: Vec<(String, Value)>,
    pub google: Option<String>,
}
impl ResetFields {
    fn read(e: &Value, key: Option<&str>) -> Self {
        let mut codex = Vec::new();
        for name in ["resets_at", "resets_in_seconds"] {
            if let Some(n) = e[name].as_u64() {
                codex.push((name.into(), n.into()));
            }
        }
        if e["plan_type"].is_string()
            && let Some(s) = field(&e["plan_type"], key)
        {
            codex.push(("plan_type".into(), s.into()));
        }
        let google = e["details"].as_array().and_then(|list| {
            list.iter().find_map(|v| {
                if v["@type"] != moepie_protocol::vendor::GOOGLE_RETRY_INFO {
                    return None;
                }
                let s = v["retryDelay"].as_str()?;
                let n = s.strip_suffix('s')?.parse::<f64>().ok()?;
                (s.len() <= 32 && n.is_finite() && n >= 0.).then(|| s.to_owned())
            })
        });
        Self { codex, google }
    }
}

// A rejected stream still has its SSE framing. Only pass the error envelope
// through the same field allowlist and credential filter as an HTTP failure.
pub(super) fn stream_detail(bytes: &[u8]) -> Option<Value> {
    use moepie_protocol::sse;
    let mut found = None;
    sse::records(bytes, |record| {
        let event = sse::event(record, sse::Format::Joined);
        let Ok(mut data) = serde_json::from_slice::<Value>(&event.data) else {
            return false;
        };
        if !data["response"]["error"].is_null() {
            found = Some(data["response"].take());
        } else if !data["error"].is_null() || event.name == Some("error") || data["type"] == "error"
        {
            found = Some(data);
        }
        found.is_some()
    });
    found
}

pub(super) async fn read(
    mut upstream: reqwest::Response,
    key: Option<&str>,
) -> (StatusCode, ErrorDetail, Option<HeaderValue>) {
    let status = upstream.status();
    let delay = retry_after(upstream.headers(), key);
    let data = error_data(&mut upstream).await;
    (status, filtered(&data, key, status), delay)
}

async fn error_data(upstream: &mut reqwest::Response) -> Value {
    tokio::time::timeout(Duration::from_secs(5), read_error(upstream))
        .await
        .ok()
        .flatten()
        .unwrap_or_default()
}

pub(super) fn reject(
    status: StatusCode,
    detail: ErrorDetail,
    delay: Option<HeaderValue>,
    client: moepie_protocol::Protocol,
) -> Response {
    let mut reply = crate::rejection(status, detail, client);
    if let Some(delay) = delay {
        reply.headers_mut().insert(RETRY_AFTER, delay);
    }
    reply
}

fn error_fields(data: &Value) -> &Value {
    data.get("error").unwrap_or(data)
}

fn filtered(data: &Value, key: Option<&str>, status: StatusCode) -> ErrorDetail {
    let fields = error_fields(data);
    let message = fields
        .get("message")
        .or_else(|| data.get("message"))
        .and_then(Value::as_str)
        .or_else(|| fields.as_str())
        .and_then(|text| safe_text(text, key))
        .unwrap_or_else(|| FALLBACK.into());
    ErrorDetail {
        code: field(&fields["code"], key),
        kind: field(&fields["type"], key).unwrap_or_else(|| error_kind(status).into()),
        message,
        param: field(&fields["param"], key),
    }
}

/// HTTP 200 may contain a provider rejection. Once generation has begun a
/// failed collection must never be retried as an initial quota refusal.
pub(super) fn failure(
    error: Error,
    provider: &Provider,
    started: bool,
) -> (StatusCode, ErrorDetail) {
    let key = provider.key();
    let fallback = StatusCode::BAD_GATEWAY;
    let reason = match error {
        Error::Failed(data) => {
            let mut detail = filtered(&data, key, fallback);
            let mut status = fallback;
            if !started {
                let text = format!(
                    "{} {} {}",
                    detail.message,
                    detail.kind,
                    detail.code.as_deref().unwrap_or_default()
                )
                .to_ascii_lowercase();
                status = initial_status(&text);
                if data["type"].as_str().is_none_or(|kind| kind == "error") {
                    detail.kind = error_kind(status).into();
                }
            }
            if crate::zen_free::is_free_limit_error(provider, &data.to_string()) {
                if !started {
                    status = StatusCode::TOO_MANY_REQUESTS;
                    detail.kind = error_kind(status).into();
                }
                crate::zen_free::explain_free_limit(&mut detail);
            }
            return (status, visible(provider, detail, status));
        }
        Error::Blocked => {
            let mut detail = named_error(provider, "request refused by the safety filter");
            detail.kind = error_kind(StatusCode::BAD_REQUEST).into();
            return (StatusCode::BAD_REQUEST, detail);
        }
        Error::Empty => "an empty reply (the model answered nothing; try again)",
        Error::Interrupted => "the reply ended before it was complete",
        Error::Read => "connection lost mid-reply (unexpected EOF)",
        Error::Invalid => "invalid provider response",
        Error::Limit => "provider response exceeds the size limit",
    };
    (fallback, named_error(provider, reason))
}

pub(super) fn visible(provider: &Provider, detail: ErrorDetail, status: StatusCode) -> ErrorDetail {
    if provider.hide_identity {
        ErrorDetail {
            message: FALLBACK.into(),
            kind: error_kind(status).into(),
            code: None,
            param: None,
        }
    } else {
        detail
    }
}

pub(super) fn effort_refusal(
    provider: &Provider,
    client: moepie_protocol::Protocol,
    message: &str,
    refused: &[String],
    takes: &[String],
) -> Response {
    let status = StatusCode::BAD_REQUEST;
    let mut reason = format!(
        "{} doesn't take reasoning effort {:?}",
        provider_name(provider),
        refused.join(", ")
    );
    if !takes.is_empty() {
        reason.push_str(" (it takes ");
        reason.push_str(&takes.join(", "));
        reason.push(')');
    }
    reason.push_str(
        ", and no other account that does could answer; pick a lower effort or another account",
    );
    if !provider.hide_identity
        && message.len() <= ERROR_LIMIT
        && let Ok(data) = serde_json::from_str(message)
    {
        let detail = filtered(&data, provider.key(), status);
        if detail.message != FALLBACK {
            reason.push_str(": ");
            reason.push_str(&detail.message);
        }
    }
    crate::failure(status, &reason, client)
}

pub(super) fn provider_name(provider: &Provider) -> String {
    if provider.hide_identity {
        return "provider".into();
    }
    safe_text(&provider.name, provider.key()).unwrap_or_else(|| "provider".into())
}

pub(super) fn named_error(provider: &Provider, reason: &str) -> ErrorDetail {
    ErrorDetail {
        code: None,
        kind: error_kind(StatusCode::BAD_GATEWAY).into(),
        message: format!("{}: {reason}", provider_name(provider)),
        param: None,
    }
}

// Match the order in 0.1.17 streamStatus. In particular, an exhausted
// context window needs a shorter request, not a retry on a fresh quota.
fn initial_status(text: &str) -> StatusCode {
    let mentions = |words: &[&str]| words.iter().any(|word| text.contains(word));
    if mentions(&[
        "context_length_exceeded",
        "exceeds the context window",
        "maximum context length",
    ]) {
        StatusCode::BAD_REQUEST
    } else if !text.contains("rate")
        && mentions(&[
            "balance",
            "credit",
            "billing",
            "payment",
            "insufficient funds",
            "余额",
            "欠费",
            "充值",
        ])
    {
        StatusCode::PAYMENT_REQUIRED
    } else if mentions(&[
        "quota",
        "rate_limit",
        "rate limit",
        "too many requests",
        "usage_limit",
        "usage limit",
        "limit reached",
        "out of budget",
        "budget exceeded",
        "budget exhausted",
        "额度",
        "限流",
        "频率",
        "频繁",
        "速率",
        "套餐",
        "用量",
        "上限",
    ]) {
        StatusCode::TOO_MANY_REQUESTS
    } else {
        StatusCode::BAD_GATEWAY
    }
}

// Never use a truncated fragment. It could end in the middle of a secret.
async fn read_error(upstream: &mut reqwest::Response) -> Option<Value> {
    let mut bytes = Vec::new();
    while let Some(chunk) = upstream.chunk().await.ok()? {
        if chunk.len() > ERROR_LIMIT - bytes.len() {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    let status = upstream.status().as_u16();
    let feedback = upstream
        .extensions_mut()
        .remove::<crate::plugins::Feedback>();
    crate::plugins::finish_sign_in(feedback, status, &bytes);
    parse_error(&bytes, upstream.headers())
}
fn parse_error(bytes: &[u8], headers: &axum::http::HeaderMap) -> Option<Value> {
    if let Ok(json) = serde_json::from_slice(bytes) {
        return Some(json);
    }
    let mime = headers
        .get(CONTENT_TYPE)?
        .to_str()
        .ok()?
        .split(';')
        .next()?
        .trim();
    if !mime.eq_ignore_ascii_case("text/plain")
        || matches!(bytes.trim_ascii_start().first(), Some(b'{' | b'[' | b'<'))
    {
        return None;
    }
    Some(Value::String(std::str::from_utf8(bytes).ok()?.to_owned()))
}

fn field(value: &Value, key: Option<&str>) -> Option<String> {
    let text = match value {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => return None,
    };
    if text.len() > 256 || text.chars().any(char::is_control) {
        return None;
    }
    safe_text(&text, key)
}

fn safe_text(text: &str, key: Option<&str>) -> Option<String> {
    if text.trim().is_empty() || text.len() > 8192 {
        return None;
    }
    // Match the configured credential exactly, including short keys and
    // JSON escapes decoded by the caller. Never guess where a cookie or a
    // password containing spaces ends.
    let text = match key {
        Some(key) if !key.is_empty() && !presets().is_anonymous_key(key) => {
            text.replace(key, "[redacted]")
        }
        _ => text.to_owned(),
    };
    let lower = text.to_ascii_lowercase();
    if ["cookie:", "password", "access_token", "refresh_token"]
        .iter()
        .any(|marker| lower.contains(marker))
    {
        return None;
    }

    // The lowercase copy has identical byte offsets, even for UTF-8 text.
    let mut result = String::new();
    let mut pos = 0;
    let mut copied = 0;
    while let Some(offset) = lower[pos..].find(token_char) {
        let start = pos + offset;
        pos = lower[start..]
            .find(|c| !token_char(c))
            .map_or(text.len(), |n| start + n);
        let word = &lower[start..pos];
        let (from, to) = match word {
            // A prefix inside a model name such as task-router is ordinary text.
            _ if word.starts_with("sk-") && word.len() >= 3 + 8 => (start, pos),
            _ if word.ends_with("api-key")
                || word == "api_key"
                || word.ends_with("authorization") =>
            {
                let tail = lower[pos..].trim_start_matches(['\'', '"']).trim_start();
                let Some(value) = tail.strip_prefix([':', '=']) else {
                    continue; // e.g. "x-api-key header is required"
                };
                let value = value.trim_start();
                if let Some(("basic" | "bearer", secret)) = value.split_once(char::is_whitespace) {
                    credential_span(&text, secret.trim_start())?
                } else if word.ends_with("authorization") && !value.starts_with(['\'', '"']) {
                    // Unknown schemes can have several fields, e.g. Digest.
                    return None;
                } else {
                    credential_span(&text, value)?
                }
            }
            "basic" | "bearer" if lower[pos..].starts_with(char::is_whitespace) => {
                credential_span(&text, lower[pos..].trim_start())?
            }
            _ => continue,
        };
        result.push_str(&text[copied..from]);
        result.push_str("[redacted]");
        copied = to;
        pos = to;
    }
    result.push_str(&text[copied..]);
    (result.len() <= 8192).then_some(result)
}

fn token_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '-' | '_')
}

// A quoted value can contain whitespace. On ambiguous quoting discard the
// diagnostic instead of risking a partial credential in the response.
fn credential_span(text: &str, value: &str) -> Option<(usize, usize)> {
    let start = text.len() - value.len();
    let first = value.chars().next()?;
    if matches!(first, '\'' | '"') {
        let content = &value[1..];
        let end = content.find(first)?;
        return (!content[..end].contains('\\')).then_some((start + 1, start + 1 + end));
    }
    let len = value
        .find(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '&' | '\'' | '"'))
        .unwrap_or(value.len());
    (len > 0).then_some((start, start + len))
}

fn retry_after(headers: &HeaderMap, key: Option<&str>) -> Option<HeaderValue> {
    delay_header(headers, key, "retry-after")
}
fn delay_header(headers: &HeaderMap, key: Option<&str>, name: &str) -> Option<HeaderValue> {
    let mut values = headers.get_all(name).iter();
    let first = values.next()?;
    let value = first.to_str().ok()?;
    if values.next().is_some() || key.is_some_and(|key| value.contains(key)) {
        return None;
    }
    let numeric = value.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        && value.parse::<f64>().is_ok_and(f64::is_finite);
    (numeric || name == "retry-after" && httpdate::parse_http_date(value).is_ok())
        .then(|| first.clone())
}
