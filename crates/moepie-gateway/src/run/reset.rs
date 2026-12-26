//! Final client policy. Only bounded, already filtered error envelopes reach here.
use super::*;
use crate::diagnostics::ResetFields;
use axum::{
    body::{HttpBody, to_bytes},
    http::{HeaderMap, header::CONTENT_LENGTH},
};
use serde_json::{Value, json};

// Cooldown calculations in outage::retry_after have a one-hour ceiling and
// prioritize milliseconds. The client's reset uses the full primary header.
fn delay(h: &HeaderMap, now: Timestamp) -> Option<Duration> {
    let (v, scale) = if let Some(v) = h.get(RETRY_AFTER) {
        let s = v.to_str().ok()?.trim();
        if let Ok(date) = httpdate::parse_http_date(s) {
            let at = Timestamp::try_from(date).ok()?;
            return Duration::try_from(at.duration_since(now)).ok();
        }
        (s, 1.)
    } else {
        (h.get("retry-after-ms")?.to_str().ok()?.trim(), 1000.)
    };
    Duration::try_from_secs_f64(v.parse::<f64>().ok()? / scale).ok()
}

pub(super) async fn finish(mut reply: Response, client: Protocol, now: Timestamp) -> Response {
    if reply.status() != StatusCode::TOO_MANY_REQUESTS {
        return reply;
    }
    let Some(wait) = delay(reply.headers(), now).filter(|d| *d > Duration::from_secs(300)) else {
        return reply;
    };
    reply
        .headers_mut()
        .insert("x-should-retry", "false".parse().unwrap());
    if client == Protocol::Messages || !matches!(reply.body().size_hint().exact(), Some(0..=65536))
    {
        return reply;
    }
    let native = reply
        .extensions_mut()
        .remove::<ResetFields>()
        .unwrap_or_default();
    let (mut parts, body) = reply.into_parts();
    let original = to_bytes(body, 65536).await.unwrap_or_default();
    let Some(mut top) = serde_json::from_slice::<Value>(&original)
        .ok()
        .filter(|v| v["error"].is_object())
    else {
        return Response::from_parts(parts, Body::from(original));
    };
    let e = &mut top["error"];
    if client == Protocol::Responses {
        for (name, value) in native.codex {
            e[name.as_str()] = value;
        }
    }
    if client == Protocol::Gemini {
        let retry = native
            .google
            .unwrap_or_else(|| format!("{}s", wait.as_secs()));
        e["details"] =
            json!([{"@type":moepie_protocol::vendor::GOOGLE_RETRY_INFO,"retryDelay":retry}]);
    } else if client != Protocol::Responses
        || !matches!(
            e["type"].as_str(),
            Some("usage_limit_reached" | "usage_not_included")
        )
    {
        if e["code"].as_str().is_none_or(str::is_empty) {
            e["code"] = "insufficient_quota".into();
        }
        if client == Protocol::Responses {
            e["type"] = "usage_limit_reached".into();
            e["resets_in_seconds"] = wait.as_secs().into();
            if let Ok(at) = now.checked_add(wait) {
                e["resets_at"] = at.as_second().into();
            }
            // Codex can use only the headers that survived response filtering.
            if !parts
                .headers
                .keys()
                .any(|k| k.as_str().starts_with("x-codex-"))
                && let Some(msg) = e["message"].as_str()
            {
                let text = promo(msg);
                if !text.is_empty()
                    && let Ok(v) = text.parse()
                {
                    parts.headers.insert("x-codex-promo-message", v);
                }
            }
        }
    }
    parts.headers.remove(CONTENT_LENGTH);
    Response::from_parts(parts, Body::from(top.to_string()))
}

#[cfg(test)]
#[path = "../../../../tests/unit-rust/src/private/reset.rs"]
mod tests;

fn promo(msg: &str) -> String {
    let mut out = String::new();
    for c in msg.chars() {
        match c {
            '—' | '–' | '−' => out.push('-'),
            '‘' | '’' => out.push('\''),
            '“' | '”' => out.push('"'),
            '…' => out.push_str("..."),
            c if c.is_whitespace() && !out.is_empty() && !out.ends_with(' ') => out.push(' '),
            c if c.is_ascii_graphic() => out.push(c),
            _ => (),
        }
        if out.len() > 600 {
            out.truncate(600);
            if let Some(at) = out.rfind(' ').filter(|i| *i > 300) {
                out.truncate(at);
            }
            break;
        }
    }
    out.trim_end_matches([' ', '.', ',', ';', ':']).to_owned()
}
