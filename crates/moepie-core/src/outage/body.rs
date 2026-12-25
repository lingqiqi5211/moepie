//! Inspect a complete JSON reply or already received SSE events, without retaining stream state.
use super::{
    Vendor,
    timing::{decoded, header, reset},
    words::*,
};
use regex_lite::Regex;
use reqwest::header::HeaderMap;
use serde_json::Value;
use std::sync::LazyLock;

pub(super) const EMPTY: &str = "an empty reply (the model answered nothing; try again)";
const BLOCKED: &str = "the provider's network firewall blocked requests from this IP; wait a while, or switch to another network or proxy";
const VERIFY: &str = "this Google account needs to be verified";
const GONE: &str = "the model's reasoning was stuck in a loop before it said anything; asked again";
pub(super) fn local(s: &str) -> bool {
    ["magpie ended this reply", EMPTY, GONE]
        .iter()
        .any(|p| s.contains(p))
}
pub(super) fn too_long(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    !["max_tokens", "max_output_tokens", "max_completion_tokens"]
        .iter()
        .any(|p| lower.contains(p))
        && !PACE_WORDS.is_match(s)
        && TOO_LONG_RE.is_match(s)
}
pub fn text_status(s: &str) -> Option<u16> {
    if local(s) || too_long(s) {
        return None;
    }
    HTTP_SAID.captures(s)?[1].parse().ok()
}
fn named(e: &Value) -> Option<u16> {
    let msg = e
        .as_str()
        .or_else(|| e["message"].as_str())
        .unwrap_or_default();
    if local(msg) || too_long(msg) {
        return None;
    }
    ["status", "code"]
        .into_iter()
        .find_map(|k| {
            e[k].as_u64()
                .filter(|n| (400..600).contains(n))
                .map(|n| n as u16)
        })
        .or_else(|| text_status(msg))
}
pub(super) fn blocked(s: &str) -> bool {
    EDGE_BLOCKED.is_match(s) || s.contains(BLOCKED)
}
pub(super) fn demanded(s: &str) -> bool {
    let s = URL_WORDS.replace_all(s, "");
    DEMAND_WORDS.is_match(&s) && !BROKE_WORDS.is_match(&s) && !SPENT_SAID_WORDS.is_match(&s)
}
fn inferred(s: &str) -> u16 {
    let l = s.to_ascii_lowercase();
    if too_long(s) {
        400
    } else if l.contains("overloaded") || demanded(s) {
        529
    } else if CREDIT_WORDS.is_match(s) && !l.contains("rate") {
        402
    } else if l.contains("too many") || QUOTA_WORDS.is_match(s) {
        429
    } else if MODEL_UNSERVED.is_match(s)
        || ["invalid", "context_length", "too long"]
            .iter()
            .any(|p| l.contains(p))
    {
        400
    } else {
        502
    }
}

fn filter(c: &str) -> Option<&str> {
    Some(match c {
        "refusal" | "sensitive" | "content_policy_rejected" => c,
        "content_filter" | "content-filter" | "content_policy_violation" => "content_filter",
        "data_inspection_failed" | "DataInspectionFailed" => "data_inspection_failed",
        "SAFETY" | "PROHIBITED_CONTENT" | "BLOCKLIST" | "SPII" | "IMAGE_SAFETY" => "safety",
        _ => return None,
    })
}
fn safety(c: &str) -> String {
    format!("safety filter: {c}")
}
fn policy(vendor: Vendor, v: &Value) -> Option<String> {
    if vendor == Vendor::Nim
        && let Some(s) = [
            &v["detail"],
            &v["message"],
            &v["error"]["message"],
            &v["error"],
        ]
        .into_iter()
        .filter_map(Value::as_str)
        .map(str::trim)
        .find(|s| NIM_SCREENED_WORDS.is_match(s))
    {
        return Some(format!("safety filter: content_safety — {s}"));
    }
    let e = if v["error"].is_object() {
        &v["error"]
    } else {
        v
    };
    let code = e["code"]
        .as_str()
        .filter(|c| !c.is_empty())
        .or_else(|| e["type"].as_str())
        .unwrap_or_default();
    let msg = e["message"].as_str().unwrap_or_default().trim();
    let reason = match filter(code) {
        Some(r) => r,
        None if POLICY_CODE.is_match(code) || SENSITIVE_CODE.is_match(code) => code,
        None if vendor == Vendor::Zhipu && code == "1301" && msg.contains("敏感") => "sensitive",
        None if code == "invalid_prompt" && FLAGGED_WORDS.is_match(msg) => code,
        None if msg == "The request was rejected because it was considered high risk" => {
            "high risk"
        }
        _ => return None,
    };
    Some(if msg.is_empty() {
        safety(reason)
    } else {
        format!("{} — {msg}", safety(reason))
    })
}
fn some(v: &Value) -> bool {
    match v {
        Value::Null | Value::Bool(false) => false,
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
        _ => true,
    }
}
fn rows(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}
fn said(part: &Value) -> bool {
    match part["type"].as_str().unwrap_or_default() {
        "text" | "output_text" | "summary_text" | "reasoning_text" => some(&part["text"]),
        "thinking" => some(&part["thinking"]),
        "message" => rows(&part["content"])
            .iter()
            .any(|p| some(&p["text"]) || some(&p["refusal"])),
        "reasoning" => ["summary", "content"]
            .iter()
            .any(|k| rows(&part[*k]).iter().any(|p| some(&p["text"]))),
        kind => kind.contains("call") || kind.contains("tool") || kind.starts_with("mcp_"),
    }
}
/// Reports a terminal marker with no content in a whole reply. The gateway
/// decides whether an empty turn is legitimate using the original request.
pub fn empty_reply(body: &[u8]) -> bool {
    let Ok(v) = serde_json::from_slice::<Value>(body) else {
        return false;
    };
    if matches!(
        v["stop_reason"].as_str(),
        Some("end_turn" | "stop_sequence" | "tool_use")
    ) {
        return !rows(&v["content"]).iter().any(said);
    }
    let choices = rows(&v["choices"]);
    if !choices.is_empty() {
        return choices.iter().all(|c| {
            let f = c["finish_reason"].as_str().unwrap_or_default();
            !matches!(f, "" | "error" | "length")
                && filter(f).is_none()
                && !chat_output(&c["message"])
                && !some(&c["message"]["reasoning_content"])
                && !some(&c["message"]["reasoning"])
        });
    }
    if v["status"] == "completed" && v["output"].is_array() {
        return !rows(&v["output"]).iter().any(said);
    }
    let candidates = rows(&v["candidates"]);
    !candidates.is_empty()
        && candidates.iter().all(|c| {
            c["finishReason"] == "STOP"
                && rows(&c["content"]["parts"]).iter().all(|p| p["text"] == "")
        })
}
fn chat_output(m: &Value) -> bool {
    !m["content"].is_null() && m["content"] != "" || some(&m["tool_calls"])
}
fn delta_output(c: &Value) -> bool {
    c["delta"].as_object().is_some_and(|d| {
        d.iter().any(|(k, v)| {
            !matches!(k.as_str(), "role" | "reasoning" | "reasoning_content")
                && !v.is_null()
                && v != ""
        })
    })
}
fn refused(v: &Value, event: Option<&str>) -> Option<String> {
    let stop = if v["type"] == "message_delta" || event == Some("message_delta") {
        &v["delta"]
    } else {
        v
    };
    if stop["stop_reason"] == "refusal" && !rows(&v["content"]).iter().any(said) {
        let d = &stop["stop_details"];
        let mut note = safety("refusal");
        let mut details = vec![];
        if let Some(s) = d["category"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            details.push(format!("category {s}"))
        }
        if let Some(s) = d["explanation"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            details.push(clip(
                &s.split_whitespace().collect::<Vec<_>>().join(" "),
                200,
            ))
        }
        if !details.is_empty() {
            note += &format!(" ({})", details.join(": "))
        }
        return Some(note);
    }
    for c in rows(&v["choices"]) {
        if event.is_some() && delta_output(c) {
            return None;
        }
        if let Some(r) = c["finish_reason"].as_str().and_then(filter)
            && !chat_output(&c["message"])
        {
            return Some(safety(r));
        }
    }
    let r = if v["response"].is_object() {
        &v["response"]
    } else {
        v
    };
    if (r["status"] == "incomplete"
        || v["type"] == "response.incomplete"
        || event == Some("response.incomplete"))
        && (event.is_some() || !rows(&r["output"]).iter().any(said))
        && let Some(code) = r["incomplete_details"]["reason"].as_str().and_then(filter)
    {
        return Some(safety(code));
    }
    if let Some(r) = v["promptFeedback"]["blockReason"].as_str().and_then(filter) {
        return Some(safety(r));
    }
    for c in rows(&v["candidates"]) {
        let parts = rows(&c["content"]["parts"]);
        if event.is_some()
            && parts
                .iter()
                .any(|p| p["text"] != "" && (p["thought"] != true || !p["text"].is_string()))
        {
            return None;
        }
        if (event.is_some() || parts.is_empty())
            && let Some(code) = c["finishReason"].as_str().and_then(filter)
        {
            return Some(safety(code));
        }
    }
    None
}

pub(super) struct ErrorBody {
    pub status: u16,
    pub words: String,
    pub json: Value,
    pub refusal: Option<String>,
}
impl ErrorBody {
    pub fn read(vendor: Vendor, status: u16, headers: &HeaderMap, body: &[u8]) -> Option<Self> {
        let named = header(headers, "x-magpie-named-status")
            .parse()
            .ok()
            .filter(|n| (400..600).contains(n));
        let status = named.unwrap_or(status);
        if (200..400).contains(&status) {
            let start = body.trim_ascii_start();
            if start.starts_with(b"event:")
                || start.starts_with(b"data:")
                || start.starts_with(b":")
            {
                return events(vendor, body);
            }
            if !start.starts_with(b"{") {
                return None;
            }
        }
        parse(vendor, status, body, None)
    }
}
fn events(vendor: Vendor, body: &[u8]) -> Option<ErrorBody> {
    let mut name = "";
    let mut data = Vec::new();
    for line in body.split(|b| *b == b'\n').chain([&[][..]]) {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if let Some(s) = line.strip_prefix(b"event:") {
            name = std::str::from_utf8(s).unwrap_or_default().trim()
        } else if let Some(s) = line.strip_prefix(b"data:") {
            data.extend_from_slice(s.trim_ascii())
        } else if line.is_empty() {
            if !data.is_empty()
                && let Some(e) = parse(vendor, 200, &data, Some(name))
            {
                return Some(e);
            }
            name = "";
            data.clear();
        }
    }
    None
}
// SSE status inference sees the original error field. Re-encoding a JSON
// value here would turn escaped words into different status hints.
fn event_status(body: &[u8], nested: bool, v: &Value) -> u16 {
    use serde_json::value::RawValue;
    #[derive(serde::Deserialize)]
    struct Envelope<'a> {
        #[serde(borrow)]
        error: Option<&'a RawValue>,
        #[serde(borrow)]
        response: Option<&'a RawValue>,
    }
    let envelope = serde_json::from_slice::<Envelope<'_>>(body).ok();
    let raw = envelope.and_then(|outer| {
        if nested {
            serde_json::from_str::<Envelope<'_>>(outer.response?.get())
                .ok()?
                .error
        } else {
            outer.error
        }
    });
    let context = format!(
        "{} {}",
        raw.map_or("", RawValue::get),
        v["message"].as_str().unwrap_or_default()
    );
    inferred(&context)
}
fn parse(vendor: Vendor, mut status: u16, body: &[u8], event: Option<&str>) -> Option<ErrorBody> {
    let v: Value = serde_json::from_slice(body).unwrap_or_default();
    let mut refusal = if status >= 400 {
        policy(vendor, &v)
    } else {
        None
    };
    let mut words = decoded(body, &v);
    if (200..400).contains(&status) {
        if !v.is_object() {
            return None;
        }
        let kind = v["type"]
            .as_str()
            .filter(|s| !s.is_empty())
            .or(event)
            .unwrap_or_default();
        let explicit =
            kind == "response.failed" || kind == "error" && (event.is_some() || some(&v["error"]));
        let nested = &v["response"]["error"];
        let e = if explicit && some(nested) {
            nested
        } else {
            &v["error"]
        };
        let has_error = e.as_str().is_some_and(|s| !s.trim().is_empty())
            || ["type", "message", "status", "code"]
                .iter()
                .any(|k| !e[*k].is_null());
        if !explicit
            && event.is_none()
            && (["choices", "content", "candidates"]
                .iter()
                .any(|k| some(&v[*k]))
                || some(&v["output"]) && v["status"] != "failed")
        {
            refusal = refused(&v, event);
            if refusal.is_none()
                && rows(&v["choices"])
                    .iter()
                    .any(|c| c["finish_reason"] == "error")
            {
                status = 502;
                words = "the reply ended with finish_reason \"error\"".into();
            }
        } else if explicit || has_error || event.is_some() && some(e) {
            if event.is_some() {
                refusal = policy(vendor, if e.is_null() { &v } else { e });
            }
            status = named(e).unwrap_or_else(|| {
                if event.is_some() {
                    event_status(body, explicit && some(nested), &v)
                } else {
                    inferred(&words)
                }
            });
        } else if rows(&v["choices"])
            .iter()
            .take_while(|c| event.is_none() || !delta_output(c))
            .any(|c| c["finish_reason"] == "error")
        {
            status = 502;
            words = "the reply ended with finish_reason \"error\"".into();
        } else if kind == "response.completed"
            && v["response"]["status"] != "incomplete"
            && v["response"].get("output").is_some_and(|o| !some(o))
            && v["response"]["usage"]
                .as_object()
                .is_some_and(|u| u.values().all(|v| v.as_u64().unwrap_or(0) == 0))
        {
            status = 502;
            words = "the reply completed with nothing in it and counted no tokens".into();
        } else {
            refusal = refusal.or_else(|| refused(&v, event));
        }
        if refusal.is_some() {
            status = 400
        } else if status < 400 {
            return None;
        }
    }
    Some(ErrorBody {
        status,
        words,
        json: v,
        refusal,
    })
}

pub(super) fn verification(s: &str, v: &Value) -> bool {
    rows(&v["error"]["details"])
        .iter()
        .any(|d| d["reason"] == "VALIDATION_REQUIRED")
        || verify_advice(s)
        || ["verify your account", "account verification required"]
            .iter()
            .any(|p| s.to_ascii_lowercase().contains(p))
}
pub(super) fn verify_advice(s: &str) -> bool {
    s.to_ascii_lowercase()
        .contains(&VERIFY.to_ascii_lowercase())
}
fn google_link(link: &str) -> bool {
    !link.contains(['\\', '"', '<', '>'])
        && !link.contains(char::is_whitespace)
        && reqwest::Url::parse(link).is_ok_and(|u| {
            u.scheme() == "https"
                && u.username().is_empty()
                && u.password().is_none()
                && u.host_str()
                    .is_some_and(|h| h == "google.com" || h.ends_with(".google.com"))
        })
}
fn advice_link(s: &str) -> Option<&str> {
    let (prefix, tail) = s.split_once(": open ")?;
    let (url, _) = tail.split_once(" in a browser")?;
    verify_advice(prefix).then_some(url)
}
pub(super) fn verify_link(b: &ErrorBody) -> Option<&str> {
    let details = rows(&b.json["error"]["details"]);
    let required = |d: &&Value| d["reason"] == "VALIDATION_REQUIRED";
    let metadata = details
        .iter()
        .filter(required)
        .flat_map(|d| ["validation_url", "validationUrl"].map(|k| &d["metadata"][k]));
    let help = details
        .iter()
        .any(|d| required(&d))
        .then_some(details)
        .into_iter()
        .flatten()
        .flat_map(|d| rows(&d["links"]))
        .map(|l| &l["url"]);
    metadata
        .chain(help)
        .filter_map(Value::as_str)
        .find(|s| google_link(s))
        .or_else(|| {
            [
                b.json["error"]["message"].as_str(),
                b.json["message"].as_str(),
                Some(b.words.as_str()),
            ]
            .into_iter()
            .flatten()
            .find_map(advice_link)
            .filter(|s| google_link(s))
        })
}
pub(super) fn verify_message(b: &ErrorBody, msg: &str) -> String {
    let fallback = "open the Antigravity app (or Gemini CLI) signed in to it and do what it asks, then try again";
    if let Some(url) = verify_link(b) {
        let prefix =
            if verify_advice(msg) || msg.contains("://") || msg == "Upstream request failed" {
                String::new()
            } else {
                format!("{msg} — ")
            };
        format!(
            "{prefix}{VERIFY}: open {url} in a browser signed in to it, verify it, then try again"
        )
    } else if msg.contains("://") || msg == "Upstream request failed" {
        format!("{VERIFY}: {fallback}")
    } else if verify_advice(msg) {
        msg.to_owned()
    } else {
        format!("{msg} — {VERIFY}: {fallback}")
    }
}
pub(super) fn clip(s: &str, max: usize) -> String {
    if let Some((i, _)) = s.char_indices().nth(max) {
        format!("{}…", &s[..i])
    } else {
        s.into()
    }
}
// Drop the entire quote if it could include credentials, a header dump or a local path.
static PRIVATE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)bearer\s|(?:authorization|cookie|api[-_ ]?key|access[-_ ]?token|refresh[-_ ]?token|password|secret|token|key)[\s"']*[:=]|\b(sk-|gh[pousr]_|github_pat_|AIza|eyJ)[a-z0-9_-]+|(?:^|[^a-z])[a-z]:[\\/]|\\\\|(?:^|[\s"'(=:])(?:~/|/[^/\s]+/)|\b(?:x-[a-z0-9-]+|[a-z0-9]+-(?:type|length|encoding|language|agent|control|id|token|key|secret|policy|version|signature|location|authorization|request-id|request-key)|sec-[a-z0-9-]+|accept-[a-z0-9-]+)["']*\s*:|\b(?:api[-_ ]?key|access[-_ ]?token|refresh[-_ ]?token|secret|password|token|key)\s+(?:is\s+)?[a-z0-9_.-]{6,}|[a-z0-9_+=-]{40,}|https?://\S*[?@]|(?:host|origin|referer|accept|headers?|authorization|cookie|connection|forwarded|range|trailer|via|proxy-authorization)["']*\s*:"#).unwrap()
});
pub(super) fn safe(s: &str) -> String {
    let s = s.trim();
    if PRIVATE.is_match(s) || s.contains(['\r', '\n', '\0', '<']) || s.contains("&#") {
        "Upstream request failed".into()
    } else {
        clip(s, 300)
    }
}
pub(super) fn message(b: &ErrorBody) -> String {
    let v = &b.json;
    let fallback = reqwest::StatusCode::from_u16(b.status)
        .ok()
        .and_then(|s| s.canonical_reason())
        .unwrap_or_default();
    let blocked = EDGE_BLOCKED.is_match(&b.words)
        && !b.words.contains("restricted this account")
        && !b.words.contains("ZCode's risk control");
    if let Some(page) = super::details::markup(&b.words, blocked) {
        let hint = if blocked {
            format!(" — {BLOCKED}")
        } else {
            String::new()
        };
        return if page.is_empty() {
            fallback.into()
        } else {
            clip(&format!("{fallback}: {page}{hint}"), 300)
        };
    }
    if blocked {
        return if fallback.is_empty() {
            BLOCKED.into()
        } else {
            format!("{fallback} — {BLOCKED}")
        };
    }
    let e = v.get("detail").unwrap_or(&v["error"]);
    let msg = [
        &v["errors"][0]["message"],
        &v["response"]["error"]["message"],
        &e["message"],
        e,
        &v["message"],
        &v["msg"],
    ]
    .into_iter()
    .filter_map(Value::as_str)
    .find(|s| !s.is_empty());
    if let Some(s) = msg {
        return safe(s);
    }
    if b.words.trim().is_empty() {
        if fallback.is_empty() {
            return String::new();
        }
        return format!(
            "{fallback}: refused with no details (an empty reply, often from a firewall or proxy in front of the API rather than the API itself)"
        );
    }
    let line = b.words.split_whitespace().collect::<Vec<_>>().join(" ");
    safe(&format!("{fallback}: {line}"))
}

/// Preserve the retry facts before a protocol adapter replaces the body.
pub fn retry_headers(vendor: Vendor, reply: &super::Reply<'_>, outward: bool) -> HeaderMap {
    let mut result = HeaderMap::new();
    for (k, v) in reply.headers {
        let name = k.as_str();
        if matches!(name, "retry-after" | "retry-after-ms")
            || name.contains("ratelimit") && name.contains("reset")
        {
            result.append(k, v.clone());
        }
    }
    let json = serde_json::from_slice(reply.body).unwrap_or_default();
    let words = decoded(reply.body, &json);
    if let Some(d) = reset(vendor, &words, &json, reply.now)
        && let Ok(t) = reply.now.checked_add(d)
    {
        result.insert("x-magpie-resets-at", t.as_second().into());
        if !result.contains_key("retry-after") {
            result.insert("retry-after", d.as_secs().into());
        }
    }
    if !outward {
        for (src, dst) in [
            ("x-magpie-limit-reset", "x-magpie-key-limit-there"),
            ("x-magpie-provider", "x-magpie-answered-there"),
            ("x-magpie-shape-told", "x-magpie-shape-told"),
        ] {
            if let Some(v) = reply.headers.get(src).filter(|v| !v.is_empty()) {
                result.insert(
                    dst,
                    if src == "x-magpie-provider" {
                        v.clone()
                    } else {
                        1.into()
                    },
                );
            }
        }
    }
    if ZDR_CODED.is_match(&words) {
        result.insert("x-magpie-zdr-refused", 1.into());
    }
    if let Some(note) = policy(vendor, &json)
        && let Ok(value) = reqwest::header::HeaderValue::from_str(&safe(&note))
    {
        result.insert("x-magpie-refused", value);
    }
    result
}
