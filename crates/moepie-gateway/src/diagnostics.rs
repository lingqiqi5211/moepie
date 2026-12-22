//! Preserve the fields that guide client retries without relaying the entire
//! upstream error, response headers or a credential embedded in a message.
use std::time::Duration;

use axum::{
    Json,
    http::{
        HeaderMap, HeaderValue,
        header::{CONTENT_TYPE, RETRY_AFTER},
    },
    response::{IntoResponse, Response},
};
use serde_json::Value;

use crate::{ErrorDetail, GatewayError, error_kind};

const FALLBACK: &str = "provider rejected the request";

pub(super) async fn rejected(mut upstream: reqwest::Response, key: Option<&str>) -> Response {
    let status = upstream.status();
    let delay = retry_after(upstream.headers(), key);
    let data = tokio::time::timeout(Duration::from_secs(5), read_error(&mut upstream))
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    let fields = data.get("error").unwrap_or(&data);
    let message = fields
        .get("message")
        .or_else(|| data.get("message"))
        .and_then(Value::as_str)
        .or_else(|| fields.as_str())
        .and_then(|text| safe_text(text, key))
        .unwrap_or_else(|| FALLBACK.into());
    let detail = ErrorDetail {
        code: field(&fields["code"], key),
        kind: field(&fields["type"], key).unwrap_or_else(|| error_kind(status).into()),
        message,
        param: field(&fields["param"], key),
    };
    let mut reply = (status, Json(GatewayError { error: detail })).into_response();
    if let Some(delay) = delay {
        reply.headers_mut().insert(RETRY_AFTER, delay);
    }
    reply
}

// Never use a truncated fragment. It could end in the middle of a secret.
async fn read_error(upstream: &mut reqwest::Response) -> Option<Value> {
    const LIMIT: usize = 64 * 1024;
    let mut bytes = Vec::new();
    while let Some(chunk) = upstream.chunk().await.ok()? {
        if chunk.len() > LIMIT - bytes.len() {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    if let Ok(json) = serde_json::from_slice(&bytes) {
        return Some(json);
    }
    let mime = upstream
        .headers()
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
    Some(Value::String(String::from_utf8(bytes).ok()?))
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
    // Work on decoded strings, including JSON unicode escapes. Suppress
    // credential-bearing diagnostics even when the value is not our key.
    let text = match key {
        Some(key) if !key.is_empty() => text.replace(key, "[redacted]"),
        _ => text.to_owned(),
    };
    let lower = text.to_ascii_lowercase();
    let sensitive = [
        "authorization",
        "bearer ",
        "basic ",
        "cookie:",
        "api-key",
        "api_key=",
        "api_key:",
        "access_token",
        "refresh_token",
        "password",
        "sk-",
    ];
    (!sensitive.iter().any(|word| lower.contains(word))).then_some(text)
}

fn retry_after(headers: &HeaderMap, key: Option<&str>) -> Option<HeaderValue> {
    let mut values = headers.get_all(RETRY_AFTER).iter();
    let first = values.next()?;
    let value = first.to_str().ok()?;
    if values.next().is_some() || key.is_some_and(|key| value.contains(key)) {
        return None;
    }
    let seconds = value.bytes().all(|b| b.is_ascii_digit()) && value.parse::<u64>().is_ok();
    (seconds || httpdate::parse_http_date(value).is_ok()).then(|| first.clone())
}
