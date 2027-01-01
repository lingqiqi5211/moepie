//! Stage 6 and 8. A compact attempt owns the entire response until EOF.
//! The caller, never this module, initiates retries and charges each attempt.
use super::seals::{self, DigestKey};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use moepie_core::outage::{
    Vendor, error_message, exceeds_context, http_error_text, protection_unavailable,
};
use moepie_protocol::{
    quirks::codex::{self, AgentError, InputMode, PreparedInput},
    reply::has_error,
    sse,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashMap;

pub(crate) const SUMMARY_LIMIT: usize = 32 << 20;
const NATIVE_LIMIT: usize = 64 << 20;
const TURN: &str = "x-codex-turn-metadata";
const SHORT: &str = "the reply ended before it was complete";

pub struct Ask {
    pub input: PreparedInput,
    pub key: Option<String>,
    pub previous: bool,
}
/// Translated summaries ask for whole replies. Native triggers remain on the
/// Responses wire and must pass the carrier check before dispatch.
pub fn prepare(
    headers: &mut HeaderMap,
    body: Vec<u8>,
    mode: InputMode,
    model: Option<&str>,
    backend_path: bool,
) -> Ask {
    let input = codex::prepare_input(body, mode, model);
    let turn = headers
        .get(TURN)
        .and_then(|h| h.to_str().ok())
        .unwrap_or_default();
    let previous = !backend_path && codex::previous_model(turn, &input.body);
    if input.compact
        && let Some(local) = codex::local_turn(turn)
        && let Ok(header) = HeaderValue::from_str(&local)
    {
        headers.insert(TURN, header);
    }
    Ask {
        key: codex::compact_key(&input.body),
        input,
        previous,
    }
}

#[derive(Debug)]
pub struct Buffered {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}
#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Limit,
    Read,
    Invalid,
    Short,
    Failed(String),
    Incomplete(String),
    Empty,
    NoCheckpoint,
}

pub async fn collect(r: reqwest::Response, mode: InputMode) -> Result<Buffered, Error> {
    let limit = match mode {
        InputMode::Summary => SUMMARY_LIMIT,
        InputMode::Own | InputMode::Native => NATIVE_LIMIT,
    };
    collect_bounded(r, limit).await
}

pub(super) async fn collect_bounded(
    mut r: reqwest::Response,
    limit: usize,
) -> Result<Buffered, Error> {
    let mut body = Vec::new();
    while let Some(chunk) = r.chunk().await.map_err(|_| Error::Read)? {
        if chunk.len() > limit - body.len() {
            return Err(Error::Limit);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(Buffered {
        status: r.status(),
        headers: std::mem::take(r.headers_mut()),
        body,
    })
}

#[derive(Default, Debug)]
struct Parsed {
    id: String,
    served: String,
    tier: String,
    usage: Option<Value>,
    items: Vec<Value>,
    status: String,
    checkpoint: Option<DigestKey>,
    reason: String,
}
impl Parsed {
    // Capture names during the existing checkpoint scan. Responses may
    // name the model only in response.created, before any output items.
    fn note_reply(&mut self, value: &Value) {
        let tier = crate::trace::reported_tier(value);
        if !tier.is_empty() {
            tier.clone_into(&mut self.tier);
        }
        for field in [&value["response"]["model"], &value["model"]] {
            if let Some(name) = field.as_str().filter(|s| !s.is_empty() && s.len() <= 1024) {
                name.clone_into(&mut self.served);
            }
        }
    }
    // The last checkpoint on either channel wins, independently of the
    // summary's preference for output_item.done over the final output array.
    fn observe(&mut self, item: &Value) {
        if let (Some(kind), Some(enc)) = (item["type"].as_str(), item["encrypted_content"].as_str())
            && let Some(key) = seals::digest(kind, enc)
        {
            self.checkpoint = Some(key);
        }
    }
    fn response(&mut self, v: &mut Value, status: &str) {
        self.status = v["status"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or(status)
            .into();
        self.reason = v["incomplete_details"]["reason"]
            .as_str()
            .unwrap_or("unknown")
            .into();
        self.usage = v.get("usage").cloned();
        if let Some(output) = v.get_mut("output").and_then(Value::as_array_mut) {
            for item in output.iter() {
                self.observe(item);
            }
            self.items = std::mem::take(output);
        }
    }
    fn finish(self) -> Result<Self, Error> {
        match self.status.as_str() {
            "incomplete" => Err(Error::Incomplete(self.reason)),
            "completed" | "" => Ok(self),
            _ => Err(Error::Empty),
        }
    }
    fn summary(&self) -> String {
        self.items
            .iter()
            .filter(|o| o["type"] == "message")
            .filter_map(|o| o["content"].as_array())
            .flatten()
            .filter_map(|p| p["text"].as_str())
            .collect()
    }
}
fn failed(v: &Value) -> Error {
    Error::Failed(error_message(v).unwrap_or("the model failed").to_owned())
}
fn parse(raw: &[u8]) -> Result<Parsed, Error> {
    let mut r = Parsed::default();
    if raw.trim_ascii_start().starts_with(b"{") {
        let mut v: Value = serde_json::from_slice(raw).map_err(|_| Error::Invalid)?;
        if v["status"] == "failed" || has_error(&v["error"]) {
            return Err(failed(&v));
        }
        r.id = v["id"].as_str().unwrap_or_default().into();
        r.note_reply(&v);
        r.response(&mut v, "");
        return r.finish();
    }
    let mut items = Vec::new();
    let mut error = None;
    sse::records(raw, |rec| {
        let ev = sse::event(rec, sse::Format::Lines);
        let Ok(mut v) = serde_json::from_slice::<Value>(&ev.data) else {
            return false;
        };
        r.note_reply(&v);
        let response = &v["response"];
        if let Some(id) = response["id"].as_str().filter(|s| !s.is_empty()) {
            r.id = id.into();
        }
        let kind = v["type"].as_str().or(ev.name).unwrap_or_default();
        match kind {
            "response.output_item.done" => {
                r.observe(&v["item"]);
                items.push(v.get_mut("item").map(Value::take).unwrap_or_default());
            }
            "response.completed" | "response.incomplete" => {
                let status = if kind == "response.completed" {
                    "completed"
                } else {
                    "incomplete"
                };
                let mut response = v.get_mut("response").map(Value::take).unwrap_or_default();
                r.response(&mut response, status);
            }
            "response.failed" | "error" => error = Some(failed(&v)),
            _ => (),
        }
        error.is_some()
    });
    if let Some(e) = error {
        return Err(e);
    }
    if r.status.is_empty() {
        return Err(Error::Short);
    }
    if !items.is_empty() {
        r.items = items;
    }
    r.finish()
}

impl Buffered {
    /// Commit only validated bytes. The host records the digest against the
    /// writer when it commits the reply. Failed HTTP statuses remain intact.
    pub fn native(&self) -> Result<DigestKey, Error> {
        if !self.status.is_success() {
            return Err(Error::Failed(self.message()));
        }
        self.checkpoint().map(|(digest, ..)| digest)
    }
    pub(super) fn checkpoint(
        &self,
    ) -> Result<(DigestKey, moepie_protocol::ir::Usage, String, String), Error> {
        let parsed = parse(&self.body)?;
        let mut usage = moepie_protocol::reply::UsageAccumulator::default();
        if let Some(counters) = parsed.usage {
            usage.update(moepie_protocol::Protocol::Responses, &counters);
        }
        Ok((
            parsed.checkpoint.ok_or(Error::NoCheckpoint)?,
            usage.snapshot(),
            parsed.served,
            parsed.tier,
        ))
    }
    fn message(&self) -> String {
        http_error_text(Vendor::OpenAi, self.status, &self.headers, &self.body)
    }
    fn retry_plain(&self, result: &Result<Parsed, Error>) -> bool {
        let code = self.status.as_u16();
        let words = String::from_utf8_lossy(&self.body).to_ascii_lowercase();
        let refused = matches!(code, 400 | 422 | 502) || code < 400 && result.is_err();
        let overflow = matches!(code, 400 | 422)
            && (exceeds_context(&words) || exceeds_context(&self.message()));
        matches!(code, 404 | 405 | 413 | 501)
            || overflow
            || code == 400 && words.contains("not found") && named_item(&words)
            || refused
                && (words.contains("unsupported_input_item") || words.contains("unknown item type"))
            || (400..500).contains(&code)
                && !matches!(code, 401 | 403 | 429)
                && words.contains("upstream request failed")
            || code >= 400 && protection_unavailable(&words)
            || matches!(result,Err(Error::Failed(s)) if protection_unavailable(s))
    }
}
fn named_item(words: &str) -> bool {
    [
        "encrypted content for item ",
        "item with id ",
        "referenced reasoning item ",
    ]
    .iter()
    .any(|prefix| {
        words.match_indices(prefix).any(|(i, _)| {
            let id = words[i + prefix.len()..].trim_start_matches('\'');
            id.split_once('_').is_some_and(|(kind, tail)| {
                !kind.is_empty()
                    && kind.bytes().all(|c| c.is_ascii_alphabetic())
                    && tail
                        .starts_with(|c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
            })
        })
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Attempt {
    Original,
    Plain,
    ToolRetry,
}
#[derive(Debug)]
pub enum Next {
    Deliver(Buffered),
    Retry(Attempt, Vec<u8>),
    Refused(Buffered),
    Failed(Error),
}
impl Ask {
    /// `fallback_id` comes from the runner's clock. No client bytes precede
    /// this decision, including when a tool-only summary needs one retry.
    pub fn summary(
        &self,
        response: Buffered,
        attempt: Attempt,
        fallback_id: &str,
    ) -> Result<Next, AgentError> {
        let http = response.status.as_u16() >= 400;
        let parsed = if http {
            Err(Error::Failed(response.message()))
        } else {
            parse(&response.body)
        };
        let local = |why: &str| {
            codex::local_summary(&self.input.body, why)
                .map(|s| Next::Deliver(events(fallback_id, &s, None)))
        };
        let retry =
            |kind| codex::plain_compact(self.input.body.clone()).map(|b| Next::Retry(kind, b));
        if attempt == Attempt::Original && response.retry_plain(&parsed) {
            return retry(Attempt::Plain);
        }
        let r = match parsed {
            Err(e)
                if self.previous
                    || attempt == Attempt::ToolRetry
                    || attempt == Attempt::Plain && !matches!(e, Error::Incomplete(_))
                    || e == Error::Short
                    || response.status == StatusCode::BAD_GATEWAY
                        && matches!(&e,Error::Failed(msg) if msg.ends_with(SHORT)) =>
            {
                return local("the summary request failed");
            }
            Err(_) if http => return Ok(Next::Refused(response)),
            Err(e) => return Ok(Next::Failed(e)),
            Ok(r) => r,
        };
        let summary = r.summary();
        if summary.trim().is_empty() {
            if attempt != Attempt::ToolRetry
                && r.items
                    .iter()
                    .any(|o| o["type"].as_str().is_some_and(|s| s.ends_with("_call")))
            {
                return retry(Attempt::ToolRetry);
            }
            if self.previous || attempt == Attempt::ToolRetry {
                return local("the model wrote no summary");
            }
            return Ok(Next::Failed(Error::Empty));
        }
        let id = if r.id.is_empty() { fallback_id } else { &r.id };
        Ok(Next::Deliver(events(id, &summary, r.usage)))
    }
}
fn events(id: &str, text: &str, usage: Option<Value>) -> Buffered {
    let item = json!({"type":"compaction","id":format!("cmp_{}",id.strip_prefix("resp_").unwrap_or(id)),"encrypted_content":codex::local_checkpoint(text)});
    let mut done = json!({"id":id,"object":"response","status":"completed","output":[item]});
    if let Some(usage) = usage {
        done["usage"] = usage;
    }
    let mut body = Vec::new();
    for event in [
        json!({"type":"response.created","response":{"id":id,"object":"response","status":"in_progress","output":[]}}),
        json!({"type":"response.output_item.added","output_index":0,"item":item}),
        json!({"type":"response.output_item.done","output_index":0,"item":item}),
        json!({"type":"response.completed","response":done}),
    ] {
        let name = event["type"].as_str().unwrap();
        body.extend_from_slice(format!("event: {name}\ndata: {event}\n\n").as_bytes());
    }
    let mut headers = HeaderMap::new();
    headers.insert(
        "content-type",
        HeaderValue::from_static("text/event-stream"),
    );
    headers.insert("cache-control", HeaderValue::from_static("no-cache"));
    Buffered {
        status: StatusCode::OK,
        headers,
        body,
    }
}

/// Per authenticated scope. At most 4096 model + prompt key digests, evicted
/// after five minutes without a failure, on success, or oldest first at capacity.
#[derive(Default)]
pub struct Failures(HashMap<DigestKey, (u8, i64)>);
const HOLD: i64 = 300_000;
impl Failures {
    pub fn held(&self, ask: &Ask, now_ms: i64) -> bool {
        !ask.previous
            && ask
                .key
                .as_ref()
                .and_then(|k| self.0.get(&DigestKey::from(Sha256::digest(k))))
                .is_some_and(|&(count, last)| count >= 3 && now_ms.saturating_sub(last) < HOLD)
    }
    pub fn record(&mut self, ask: &Ask, status: u16, now_ms: i64) {
        let Some(key) = &ask.key else {
            return;
        };
        let key = Sha256::digest(key).into();
        if status < 400 {
            self.0.remove(&key);
            return;
        }
        if matches!(status, 401 | 403) {
            return;
        }
        self.0
            .retain(|_, (_, last)| now_ms.saturating_sub(*last) < HOLD);
        if self.0.len() >= 4096
            && !self.0.contains_key(&key)
            && let Some((&old, _)) = self.0.iter().min_by_key(|(_, (_, last))| *last)
        {
            self.0.remove(&old);
        }
        let entry = self.0.entry(key).or_default();
        *entry = (entry.0.saturating_add(1), now_ms);
    }
}
