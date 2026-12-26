//! Inspect a complete JSON reply or already received SSE events, without retaining stream state.
use super::{
    Vendor,
    timing::{decoded, header, reset},
    words::*,
};
use moepie_protocol::{array as rows, sse};
use reqwest::header::HeaderMap;
use serde_json::Value;

pub(super) const EMPTY: &str = "an empty reply (the model answered nothing; try again)";
pub(super) const FINISH_FAILED: &str = "the reply ended with finish_reason \"error\"";
pub(super) const EMPTY_COMPLETED: &str =
    "the reply completed with nothing in it and counted no tokens";
const BLOCKED: &str = "the provider's network firewall blocked requests from this IP; wait a while, or switch to another network or proxy";
const VERIFY: &str = "this Google account needs to be verified";
const GONE: &str = "the model's reasoning was stuck in a loop before it said anything; asked again";
pub(super) fn local(s: &str) -> bool {
    ["magpie ended this reply", EMPTY, GONE]
        .iter()
        .any(|p| s.contains(p))
}
pub(super) fn too_long(s: &str) -> bool {
    let s = super::wire::prefix(s);
    let lower = s.to_ascii_lowercase();
    !["max_tokens", "max_output_tokens", "max_completion_tokens"]
        .iter()
        .any(|p| lower.contains(p))
        && !PACE_WORDS.is_match(s)
        && TOO_LONG_RE.is_match(s)
}
pub fn text_status(s: &str) -> Option<u16> {
    let s = super::wire::prefix(s);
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
/// `words` adds the decoded strings, which 0.1.17 reads only for a busy vendor
/// and an empty balance. The other hints see the original spelling.
fn inferred(s: &str, words: &str) -> u16 {
    let s = super::wire::prefix(s);
    let words = super::wire::prefix(words);
    let l = s.to_ascii_lowercase();
    if too_long(s) {
        400
    } else if l.contains("overloaded") || demanded(words) {
        529
    } else if CREDIT_WORDS.is_match(words) && !l.contains("rate") {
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
    let full = e["message"].as_str().unwrap_or_default().trim();
    let msg = super::wire::prefix(full);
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
    let reason = clean(reason, 200);
    Some(if msg.is_empty() {
        safety(&reason)
    } else {
        // Redaction needs the whole message to see where it was cut.
        format!("{} — {}", safety(&reason), clean(full, 1000))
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
// A whole turn may contain thinking alone. Only visible output protects
// a partial stream from a later error or empty completion.
fn said(part: &Value) -> bool {
    match part["type"].as_str().unwrap_or_default() {
        "summary_text" | "reasoning_text" => some(&part["text"]),
        "thinking" => some(&part["thinking"]),
        "reasoning" => ["summary", "content"]
            .iter()
            .any(|k| rows(&part[*k]).iter().any(|p| some(&p["text"]))),
        _ => visible(part),
    }
}
fn visible(part: &Value) -> bool {
    match part["type"].as_str().unwrap_or_default() {
        "text" | "output_text" => some(&part["text"]),
        "message" => rows(&part["content"])
            .iter()
            .any(|p| some(&p["text"]) || some(&p["refusal"])),
        kind => kind.contains("call") || kind.contains("tool") || kind.starts_with("mcp_"),
    }
}
/// Reports a terminal marker with no content in a whole reply. The gateway
/// decides whether an empty turn is legitimate using the original request.
pub fn empty_reply(body: &[u8]) -> bool {
    empty(&super::wire::parse(body).1)
}
pub(super) fn empty(v: &Value) -> bool {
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
pub(super) fn delta_output(c: &Value) -> bool {
    let d = &c["delta"];
    d.as_object().is_some_and(|fields| {
        fields.iter().any(|(k, v)| match k.as_str() {
            "role" | "reasoning" | "reasoning_content" => false,
            "content" => v.is_boolean() || some(v),
            _ => some(v),
        })
    })
}
/// The vendor failed the turn before any of it was said.
fn ended_by_error(v: &Value) -> bool {
    let choices = rows(&v["choices"]);
    choices.iter().any(|c| c["finish_reason"] == "error")
        && !choices.iter().any(|c| chat_output(&c["message"]))
}
/// 0.1.17 counts these four. A total or a reasoning share is not its own count.
fn uncounted(usage: &Value) -> bool {
    let input = &usage["input_tokens_details"];
    usage.is_object()
        && [
            &usage["input_tokens"],
            &usage["output_tokens"],
            &input["cached_tokens"],
            &input["cache_write_tokens"],
        ]
        .iter()
        .all(|n| n.as_u64().unwrap_or(0) == 0)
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
            details.push(format!("category {}", clean(s, 200)))
        }
        if let Some(s) = d["explanation"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            details.push(clean(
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
    pub named: Option<u16>,
    pub status: u16,
    pub words: String,
    /// `words` ends where the scan did, perhaps inside a word.
    pub cut: bool,
    pub json: Value,
    pub refusal: Option<String>,
}
fn named_status(headers: &HeaderMap) -> Option<u16> {
    header(headers, "x-magpie-named-status")
        .parse()
        .ok()
        .filter(|n| (400..600).contains(n))
}
pub(super) fn whole(
    vendor: Vendor,
    status: u16,
    headers: &HeaderMap,
    body: &[u8],
    json: &Value,
) -> Option<Verdict> {
    let Some(marked) = named_status(headers) else {
        return assess(vendor, status, body, None, json);
    };
    let mut found = assess(vendor, marked, body, None, json)?;
    if (200..400).contains(&status) {
        found.refusal = found.refusal.or_else(|| refused(json, None));
        if found.refusal.is_some() {
            found.status = 400;
        }
    }
    Some(found)
}
impl ErrorBody {
    pub fn read(vendor: Vendor, status: u16, headers: &HeaderMap, body: &[u8]) -> Option<Self> {
        let named = named_status(headers);
        if (200..400).contains(&status) {
            let start = body.trim_ascii_start();
            if start.starts_with(b"event:")
                || start.starts_with(b"data:")
                || start.starts_with(b"id:")
                || start.starts_with(b"retry:")
                || start.starts_with(b":")
            {
                let mut found = events(vendor, body);
                if let (Some(e), Some(status)) = (&mut found, named)
                    && e.refusal.is_none()
                {
                    e.status = status;
                }
                if found.is_some() || named.is_none() {
                    return found;
                }
            } else if named.is_none() && !start.starts_with(b"{") {
                return None;
            }
        }
        let (wire, json) = super::wire::parse(body);
        Some(whole(vendor, status, headers, wire.as_bytes(), &json)?.with_json(json))
    }
}
fn events(vendor: Vendor, body: &[u8]) -> Option<ErrorBody> {
    let mut found = None;
    let mut prior = false;
    sse::records(body, |record| {
        let e = sse::event(record, sse::Format::Joined);
        if !e.data.is_empty() {
            let name = e.name.unwrap_or_default();
            let (wire, json) = super::wire::parse(&e.data);
            let event = StreamEvent { name, prior };
            if let Some(v) = assess(vendor, 200, wire.as_bytes(), Some(event), &json) {
                found = Some(v.with_json(json));
            } else if !prior {
                prior = output(name, &json);
            }
        }
        found.is_some()
    });
    found
}
// SSE status inference sees the original error field. Re-encoding a JSON
// value here would turn escaped words into different status hints.
fn event_status(body: &[u8], nested: bool, v: &Value) -> u16 {
    let error = if nested {
        &v["response"]["error"]
    } else {
        &v["error"]
    };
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
    let raw = raw.map_or("", RawValue::get);
    let message = super::wire::prefix(v["message"].as_str().unwrap_or_default());
    inferred(
        &format!("{} {message}", super::wire::prefix(raw)),
        &format!("{} {message}", decoded(raw.as_bytes(), error)),
    )
}
fn output(name: &str, v: &Value) -> bool {
    if rows(&v["choices"]).iter().any(delta_output) {
        return true;
    }
    let kind = v["type"].as_str().filter(|s| !s.is_empty()).unwrap_or(name);
    super::Fault::response_output(kind, v)
}

impl super::Fault {
    /// Shared by the buffered SSE reader and the live stream observer.
    pub fn response_output(kind: &str, v: &Value) -> bool {
        let Some(event) = kind.strip_prefix("response.") else {
            return false;
        };
        match event {
            "output_text.done" => some(&v["text"]),
            "output_item.added" | "output_item.done" => visible(&v["item"]),
            "content_part.added" | "content_part.done" => visible(&v["part"]),
            _ => {
                let reply = event.contains("_call")
                    || [
                        "mcp_",
                        "audio",
                        "output_audio",
                        "refusal.",
                        "output_text.",
                        "output_item.",
                        "content_part.",
                    ]
                    .iter()
                    .any(|p| event.starts_with(p));
                reply && (!event.ends_with(".delta") || some(&v["delta"]))
            }
        }
    }
}

impl Verdict {
    fn with_json(self, json: Value) -> ErrorBody {
        ErrorBody {
            named: self.named,
            status: self.status,
            words: self.words,
            cut: self.cut,
            json,
            refusal: self.refusal,
        }
    }
}

/// What `assess` finds. The caller keeps the JSON it was read from.
pub(super) struct Verdict {
    pub named: Option<u16>,
    pub status: u16,
    pub words: String,
    pub cut: bool,
    pub refusal: Option<String>,
}

pub(super) struct StreamEvent<'a> {
    pub name: &'a str,
    pub prior: bool,
}

pub(super) fn assess(
    vendor: Vendor,
    mut status: u16,
    body: &[u8],
    event: Option<StreamEvent<'_>>,
    v: &Value,
) -> Option<Verdict> {
    let mut explicit_status = None;
    let prior = event.as_ref().is_some_and(|e| e.prior);
    let event = event.map(|e| e.name);
    let mut refusal = if status >= 400 {
        policy(vendor, v)
    } else {
        None
    };
    let mut words = decoded(body, v);
    let mut cut = super::wire::bounded(body).len() < body.len();
    if (200..400).contains(&status) {
        if !v.is_object() {
            return None;
        }
        let kind = v["type"]
            .as_str()
            .filter(|s| !s.is_empty())
            .or(event)
            .unwrap_or_default();
        let explicit = matches!(event, Some("error" | "response.failed"))
            || kind == "response.failed"
            || kind == "error" && (event.is_some() || some(&v["error"]));
        let nested = &v["response"]["error"];
        let envelope = if explicit && some(nested) {
            &v["response"]
        } else {
            v
        };
        let e = &envelope["error"];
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
            refusal = refused(v, event);
            if refusal.is_none() && ended_by_error(v) {
                status = 502;
                (words, cut) = (FINISH_FAILED.into(), false);
            }
        } else if explicit || has_error || event.is_some() && some(e) {
            refusal = policy(vendor, if e.is_object() { e } else { envelope });
            explicit_status = named(e);
            status = explicit_status.unwrap_or_else(|| {
                if event.is_some() {
                    event_status(body, explicit && some(nested), v)
                } else {
                    inferred(&words, &words)
                }
            });
        } else if !prior && ended_by_error(v) && !rows(&v["choices"]).iter().any(delta_output) {
            status = 502;
            (words, cut) = (FINISH_FAILED.into(), false);
        } else if !prior
            && kind == "response.completed"
            && v["response"]["status"] != "incomplete"
            && v["response"].get("output").is_some_and(|o| !some(o))
            && uncounted(&v["response"]["usage"])
        {
            status = 502;
            (words, cut) = (EMPTY_COMPLETED.into(), false);
        } else {
            refusal = refusal.or_else(|| refused(v, event));
        }
        if refusal.is_some() {
            status = 400
        } else if status < 400 {
            return None;
        }
    }
    Some(Verdict {
        named: explicit_status,
        status,
        words,
        cut,
        refusal,
    })
}

pub(super) fn verification(s: &str, v: &Value) -> bool {
    rows(&v["error"]["details"])
        .iter()
        .any(|d| d["reason"] == "VALIDATION_REQUIRED")
        || VERIFY_ADVICE.is_match(s)
        || ["verify your account", "account verification required"]
            .iter()
            .any(|p| s.to_ascii_lowercase().contains(p))
}
fn google_link(link: &str) -> bool {
    !link.contains(['\\', '"', '<', '>'])
        && !link.contains(|c: char| c.is_whitespace() || c.is_control())
        && reqwest::Url::parse(link).is_ok_and(|u| {
            u.scheme() == "https"
                && u.username().is_empty()
                && u.password().is_none()
                && u.host_str()
                    .is_some_and(|h| h == "google.com" || h.ends_with(".google.com"))
        })
}
fn advice_links(s: &str) -> impl Iterator<Item = &str> {
    VERIFY_LINK
        .captures_iter(super::wire::prefix(s))
        .filter_map(|m| Some(m.get(1)?.as_str()))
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
            .flat_map(advice_links)
            .find(|s| google_link(s))
        })
}
pub(super) fn verify_message(b: &ErrorBody, msg: &str) -> String {
    let fallback = "open the Antigravity app (or Gemini CLI) signed in to it and do what it asks, then try again";
    let advice = VERIFY_ADVICE.find(msg);
    if let Some(url) = verify_link(b) {
        let said = advice.map_or(msg, |m| &msg[..m.start()]);
        let prefix = if said.contains("://") || said == "Upstream request failed" {
            String::new()
        } else if advice.is_some() {
            said.into()
        } else {
            format!("{said} — ")
        };
        format!(
            "{prefix}{VERIFY}: open {url} in a browser signed in to it, verify it, then try again"
        )
    } else if msg.contains("://") || msg == "Upstream request failed" {
        format!("{VERIFY}: {fallback}")
    } else if advice.is_some() {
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
pub(super) use super::redact::{clean, safe};
pub(super) fn message(b: &ErrorBody) -> String {
    let msg = detail(b);
    if COMMAND_GO.is_match(&b.words) {
        let hint = "a Go plan's key works in magpie through the Command Code plugin (Plugins › Command Code, then sign in with the key), which asks Command Code as its CLI does; a Command Code API-key provider can't use it";
        return clip(&format!("{msg} — {hint}"), 300);
    }
    msg
}
fn led(status: &str, said: &str) -> String {
    if status.is_empty() {
        said.into()
    } else {
        format!("{status}: {said}")
    }
}
fn detail(b: &ErrorBody) -> String {
    let v = &b.json;
    let words = if b.cut {
        super::redact::whole_words(&b.words)
    } else {
        &b.words
    };
    let fallback = reqwest::StatusCode::from_u16(b.status)
        .ok()
        .and_then(|s| s.canonical_reason())
        .unwrap_or_default();
    let blocked = EDGE_BLOCKED.is_match(&b.words)
        && !b.words.contains("restricted this account")
        && !b.words.contains("ZCode's risk control");
    if let Some(page) = super::details::markup(words, blocked) {
        let hint = if blocked {
            format!(" — {BLOCKED}")
        } else {
            String::new()
        };
        return if page.is_empty() {
            fallback.into()
        } else {
            clip(&led(fallback, &format!("{page}{hint}")), 300)
        };
    }
    if blocked {
        return if fallback.is_empty() {
            BLOCKED.into()
        } else {
            format!("{fallback} — {BLOCKED}")
        };
    }
    if let Some(s) = super::wire::said(v) {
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
    let line = words.split_whitespace().collect::<Vec<_>>().join(" ");
    safe(&led(fallback, &line))
}

/// Preserve the retry facts before a protocol adapter replaces the body.
pub fn retry_headers(vendor: Vendor, reply: &super::Reply<'_>, outward: bool) -> HeaderMap {
    let mut result = HeaderMap::new();
    for (k, v) in reply.headers {
        let name = k.as_str();
        if matches!(name, "retry-after" | "retry-after-ms")
            || name.contains("ratelimit") && name.contains("reset")
            || !outward && name.contains("ratelimit-unified") && name.ends_with("-status")
        {
            result.append(k, v.clone());
        }
    }
    let (_, json) = super::wire::parse(reply.body);
    let words = decoded(reply.body, &json);
    if let Some(d) = reset(&words, &json, reply.now)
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
    if policy(vendor, &json).is_some() {
        result.insert("x-magpie-refused", 1.into());
    }
    result
}
