//! Keep the original JSON tokens on the wire. Only compact whitespace for
//! multiline SSE and field comparisons. A socket remembers digests, not prompts.
use super::{Failure, limits};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use serde_json::Value;

pub(super) const META: &str = "codex.response.metadata";
const TIMING: &str = "responsesapi.websocket_timing";

#[cfg(test)]
#[path = "../../../../tests/unit-rust/tests/codex_socket/frames.rs"]
mod tests;

// Read just the two relevant tokens. Relay-specific field types must not
// turn an otherwise valid event (including a status error) into a cut.
#[derive(serde::Deserialize)]
struct Fields<'a> {
    #[serde(rename = "type", borrow)]
    kind: Option<&'a RawValue>,
    #[serde(borrow)]
    response: Option<&'a RawValue>,
}

// Match gjson's String conversion, including exact integer tokens and raw
// objects. A missing or null field does not supply an event name or ID.
fn text(value: &RawValue) -> Option<String> {
    let raw = value.get();
    match raw.as_bytes()[0] {
        b'n' => None,
        b'"' => serde_json::from_str(raw).ok(),
        b'-' | b'0'..=b'9' if raw.contains(['.', 'e', 'E']) => {
            Some(raw.parse::<f64>().ok()?.to_string())
        }
        _ => Some(raw.into()),
    }
}

pub(super) struct Frame {
    pub kind: String,
    id: Option<String>,
}
impl Frame {
    pub fn parse(raw: &str) -> Result<Self, Failure> {
        let fields: Fields = serde_json::from_str(raw).map_err(|_| Failure::Protocol)?;
        let kind = fields.kind.and_then(text).unwrap_or_default();
        let id = fields
            .response
            .filter(|_| kind == moepie_protocol::reply::kind::COMPLETED)
            .and_then(|r| {
                let response = serde_json::from_str::<Object>(r.get()).ok()?;
                text(response.get("id")?)
            });
        Ok(Self { kind, id })
    }
    pub fn timing(&self) -> bool {
        self.kind == TIMING
    }
    pub fn id(self) -> Option<String> {
        self.id.filter(|s| !s.is_empty())
    }
}
pub(super) fn timing(raw: &str) -> bool {
    Frame::parse(raw).is_ok_and(|v| v.timing())
}

pub(super) fn reserved(key: &str) -> bool {
    key.starts_with("sec-websocket-")
        || matches!(
            key,
            "connection"
                | "keep-alive"
                | "proxy-connection"
                | "transfer-encoding"
                | "upgrade"
                | "te"
                | "trailer"
                | "content-length"
                | "content-type"
                | "content-encoding"
                | "proxy-authorization"
                | "host"
        )
}
fn merge(h: &mut HeaderMap, fields: &Value, overwrite: bool) {
    if let Some(map) = fields.as_object() {
        for (key, v) in map {
            let Ok(name) = HeaderName::try_from(key) else {
                continue;
            };
            if reserved(name.as_str())
                || (!overwrite && h.get(&name).is_some_and(|v| !v.is_empty()))
            {
                continue;
            }
            let value = match v {
                Value::String(s) => s.clone(),
                Value::Null => String::new(),
                other => other.to_string(),
            };
            if let Ok(value) = HeaderValue::try_from(value) {
                h.insert(name, value);
            }
        }
    }
}

pub(super) fn prelude(
    kind: &str,
    raw: &str,
    h: &mut HeaderMap,
) -> Result<Option<(StatusCode, String)>, Failure> {
    let v: Value = serde_json::from_str(raw).map_err(|_| Failure::Protocol)?;
    match kind {
        limits::EVENT => limits::fill(h, &v),
        META => merge(h, &v["headers"], false),
        "error" => {
            if v["error"]["code"] == "websocket_connection_limit_reached" {
                return Err(Failure::ConnectionLimit);
            }
            let number = |v: &Value| {
                v.as_i64()
                    .or_else(|| v.as_str()?.parse().ok())
                    .unwrap_or_default()
            };
            let mut status = number(&v["status"]);
            if status == 0 {
                status = number(&v["status_code"]);
            }
            if (400..=599).contains(&status) {
                merge(h, &v["headers"], true);
                merge(h, &v["error"]["headers"], true);
                let body = if v["error"].is_object() {
                    let root =
                        serde_json::from_str::<Object>(raw).map_err(|_| Failure::Protocol)?;
                    format!("{{\"error\":{}}}", root["error"].get())
                } else {
                    raw.into()
                };
                return Ok(Some((StatusCode::from_u16(status as u16).unwrap(), body)));
            }
        }
        _ => (),
    }
    Ok(None)
}
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

type Object<'a> = BTreeMap<String, &'a RawValue>;
type Sum = [u8; 32];

fn compact(raw: &str) -> String {
    let mut quoted = false;
    let mut escape = false;
    raw.chars()
        .filter(|&c| {
            if escape {
                escape = false;
            } else if c == '"' {
                quoted = !quoted;
            } else if c == '\\' {
                escape = true;
            }
            quoted || !c.is_ascii_whitespace()
        })
        .collect()
}

pub(super) fn sse(kind: &str, data: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + kind.len() + 18);
    if !kind.is_empty() && !kind.contains(['\r', '\n']) {
        out.extend_from_slice(b"event: ");
        out.extend_from_slice(kind.as_bytes());
        out.push(b'\n');
    }
    out.extend_from_slice(b"data: ");
    if data.contains(['\r', '\n']) && serde_json::from_str::<&RawValue>(data).is_ok() {
        out.extend_from_slice(compact(data).as_bytes());
    } else {
        out.extend_from_slice(data.as_bytes());
    }
    out.extend_from_slice(b"\n\n");
    out
}

// `value` is borrowed directly from `body` by serde_json.
fn replace(body: &str, value: &RawValue, replacement: &str) -> String {
    let at = value.get().as_ptr() as usize - body.as_ptr() as usize;
    [&body[..at], replacement, &body[at + value.get().len()..]].concat()
}

pub(super) fn message(body: &[u8], headers: &HeaderMap) -> Option<String> {
    if body.len() > crate::access::BODY_LIMIT {
        return None;
    }
    let body = std::str::from_utf8(body).ok()?.trim();
    let root: Object = serde_json::from_str(body).ok()?;
    let stream = root.get("stream")?.get();
    let enabled = match serde_json::from_str(stream).ok()? {
        serde_json::Value::Bool(b) => b,
        serde_json::Value::Number(n) => n.as_f64()? != 0.0,
        serde_json::Value::String(s) => {
            matches!(s.to_ascii_lowercase().as_str(), "true" | "t" | "1")
        }
        _ => false,
    };
    if !enabled || root.contains_key("type") {
        return None;
    }
    let state = headers.get("x-codex-turn-state").filter(|s| !s.is_empty());
    let lite = headers
        .get("x-openai-internal-codex-responses-lite")
        .is_some_and(|s| s.as_bytes().eq_ignore_ascii_case(b"true"));
    if state.is_none() && !lite {
        return Some(body.to_owned());
    }
    let old = root.get("client_metadata");
    let mut meta = match old {
        Some(value) if value.get() != "null" => serde_json::from_str::<Object>(value.get()).ok()?,
        _ => Object::new(),
    };
    let turn;
    if let Some(value) = state {
        turn = serde_json::value::to_raw_value(value.to_str().ok()?).ok()?;
        meta.entry("x-codex-turn-state".into()).or_insert(&turn);
    }
    if lite {
        meta.entry("ws_request_header_x_openai_internal_codex_responses_lite".into())
            .or_insert(serde_json::from_str(r#""true""#).unwrap());
    }
    let raw = serde_json::to_string(&meta).ok()?;
    Some(match old {
        Some(value) => replace(body, value, &raw),
        None => format!(
            "{},\"client_metadata\":{raw}}}",
            body.strip_suffix('}')?.trim_end()
        ),
    })
}

pub(super) fn create(body: &str) -> Option<String> {
    let raw = serde_json::from_str::<&RawValue>(body).ok()?;
    let rest = raw.get().strip_prefix('{')?.trim_start();
    let comma = if rest == "}" { "" } else { "," };
    Some(format!("{{\"type\":\"response.create\"{comma}{rest}"))
}

// Canonicalize object order and decoded JSON strings. Preserve numeric tokens
// (including large tool arguments) and array positions exactly.
fn fingerprint(raw: &str, depth: usize, hash: &mut Sha256) -> Option<()> {
    if depth > 128 {
        return None;
    }
    match raw.as_bytes()[0] {
        b'{' => {
            hash.update(b"{");
            for (key, value) in serde_json::from_str::<Object>(raw).ok()? {
                let v = value.get();
                if (depth == 0 && matches!(key.as_str(), "id" | "status"))
                    || matches!(key.as_str(), "annotations" | "logprobs")
                    || v == "null"
                    || (v.starts_with('[') && v[1..].trim_start() == "]")
                {
                    continue;
                }
                hash.update(serde_json::to_vec(&key).ok()?);
                hash.update(b":");
                fingerprint(v, depth + 1, hash)?;
                hash.update(b",");
            }
            hash.update(b"}");
        }
        b'[' => {
            hash.update(b"[");
            for value in serde_json::from_str::<Vec<&RawValue>>(raw).ok()? {
                fingerprint(value.get(), depth + 1, hash)?;
                hash.update(b",");
            }
            hash.update(b"]");
        }
        b'"' => hash.update(serde_json::to_vec(&serde_json::from_str::<String>(raw).ok()?).ok()?),
        _ => hash.update(raw),
    }
    Some(())
}

fn item(raw: &RawValue) -> Option<Sum> {
    if !raw.get().starts_with('{') {
        return None;
    }
    let mut h = Sha256::new();
    fingerprint(raw.get(), 0, &mut h)?;
    Some(h.finalize().into())
}

pub(super) struct History {
    fields: Sum,
    input: Vec<Sum>,
    output: Vec<(Sum, bool)>,
}

impl History {
    pub fn parse(body: &str) -> Option<Self> {
        let mut root = serde_json::from_str::<Object>(body).ok()?;
        if root.contains_key("previous_response_id") {
            return None;
        }
        let raw = root.remove("input")?.get();
        let input = serde_json::from_str::<Option<Vec<&RawValue>>>(raw)
            .ok()?
            .unwrap_or_default()
            .into_iter()
            .map(item)
            .collect::<Option<_>>()?;
        root.remove("stream_options");
        root.remove("client_metadata");
        let mut fields = Sha256::new();
        for (key, value) in root {
            fields.update(serde_json::to_vec(&key).ok()?);
            fields.update(b":");
            fields.update(compact(value.get()));
            fields.update(b",");
        }
        Some(Self {
            fields: fields.finalize().into(),
            input,
            output: Vec::new(),
        })
    }

    pub fn record(&mut self, frame: &str) -> Option<()> {
        let root = serde_json::from_str::<Object>(frame).ok()?;
        let raw = root.get("item")?;
        let obj = serde_json::from_str::<Object>(raw.get()).ok()?;
        let reasoning = obj
            .get("type")
            .and_then(|v| serde_json::from_str::<String>(v.get()).ok())
            .as_deref()
            == Some("reasoning");
        self.output.push((item(raw)?, reasoning));
        Some(())
    }

    pub fn delta(&self, id: &str, body: &str, next: &Self, translated: bool) -> Option<String> {
        if id.is_empty() || self.fields != next.fields || !next.input.starts_with(&self.input) {
            return None;
        }
        let mut n = self.input.len();
        for (sum, reasoning) in &self.output {
            if next.input.get(n) == Some(sum) {
                n += 1;
            } else if !(translated && *reasoning) {
                return None;
            }
        }
        let root = serde_json::from_str::<Object>(body).ok()?;
        let input = root.get("input")?;
        let items = serde_json::from_str::<Vec<&RawValue>>(input.get()).ok()?;
        let tail = serde_json::to_string(items.get(n..)?).ok()?;
        let delta = replace(body, input, &tail);
        Some(format!(
            "{{\"previous_response_id\":{},{}",
            serde_json::to_string(id).ok()?,
            delta.trim_start().strip_prefix('{')?.trim_start()
        ))
    }
}
