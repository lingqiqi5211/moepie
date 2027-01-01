//! Keep only what outage policy and accounting read. Field shapes vary even
//! within a single array. Borrow generated values and never decode their text.
use super::Protocol;
use moepie_core::outage::Fault;
use moepie_protocol::array;
use serde_json::{Value, value::RawValue};
use std::collections::BTreeMap;

type Fields<'a> = BTreeMap<String, &'a RawValue>;

// Fields outside these paths (images, tool arguments, etc.) are skipped.
// Only the top level and one response wrapper can contain a whole reply.
#[derive(Clone, Copy)]
enum Shape {
    Outer,
    Reply,
    Choice,
    Message,
    Candidate,
    Content,
    Part,
    Detail,
    Counters,
    Breakdown,
    Status,
}

fn marker(raw: &str) -> Value {
    match raw {
        "null" => Value::Null,
        "\"\"" | "false" => "".into(),
        s if s.starts_with(['[', '{']) && s[1..s.len() - 1].trim_ascii().is_empty() => "".into(),
        _ => "+".into(),
    }
}

fn object(raw: &str, shape: Shape) -> Value {
    if !raw.starts_with('{') {
        return Value::Null;
    }
    serde_json::from_str::<Fields<'_>>(raw)
        .map(|fields| project(fields, shape))
        .unwrap_or_default()
}

fn rows(raw: &str, shape: Shape) -> Value {
    if !raw.starts_with('[') {
        return Value::Null;
    }
    let items: Vec<&RawValue> = serde_json::from_str(raw).unwrap_or_default();
    Value::Array(
        items
            .into_iter()
            .map(|item| object(item.get(), shape))
            .collect(),
    )
}

fn status_value(raw: &str) -> Value {
    const LIMIT: usize = 32 * 1024;
    if raw.len() <= LIMIT {
        return serde_json::from_str(raw).unwrap_or_default();
    }
    if !raw.starts_with('"') {
        return marker(raw);
    }
    // Limit the decoded text. Escapes may take more bytes on the wire.
    let prefix = |s: &str| Value::from(&s[..s.floor_char_boundary(LIMIT)]);
    if let Ok(s) = serde_json::from_str::<&str>(raw) {
        return prefix(s);
    }
    serde_json::from_str::<String>(raw)
        .map(|s| prefix(&s))
        .unwrap_or_default()
}

fn project(fields: Fields<'_>, shape: Shape) -> Value {
    use Shape::*;
    let mut projected = serde_json::Map::new();
    for (key, value) in fields {
        let raw = value.get();
        let v = match (shape, key.as_str()) {
            (Outer, "response") => object(raw, Reply),
            (Outer | Reply, "choices") => rows(raw, Choice),
            (Outer | Reply, "candidates") => rows(raw, Candidate),
            (Outer | Reply, "content" | "output") | (Content, "parts") => rows(raw, Part),
            (Choice, "message") => object(raw, Message),
            (Outer, "message") => object(raw, Reply),
            (Candidate, "content") => object(raw, Content),
            (Part, "content" | "summary") if raw.starts_with('[') => rows(raw, Detail),
            (Part, "content") if raw.starts_with('"') => marker(raw),
            // Chat treats any non-null content except the empty string as output.
            (Message, "content") if !matches!(raw, "null" | "\"\"") => "+".into(),
            (Part | Detail, "text" | "thinking" | "refusal")
            | (Message, "content" | "tool_calls" | "reasoning" | "reasoning_content") => {
                marker(raw)
            }
            (Outer | Reply | Part, "type")
            | (Outer | Reply, "status" | "stop_reason")
            | (Outer | Reply | Counters, "service_tier")
            | (Choice, "finish_reason")
            | (Candidate, "finishReason") => {
                // Non-string tags have no meaning. A generated blob in a tag
                // must not force an allocation proportional to the reply.
                if !raw.starts_with('"') || raw.len() > 1024 {
                    continue;
                }
                serde_json::from_str(raw).unwrap_or_default()
            }
            (Outer | Reply, "usage" | "usageMetadata") => object(raw, Counters),
            (Counters, "magpie_cache_unknown") if raw == "true" => Value::Bool(true),
            (Counters, _) if raw.starts_with('{') => object(raw, Breakdown),
            (Counters | Breakdown, _) => {
                // Leave counter names and accounting semantics to UsageAccumulator.
                let Ok(count) = raw.parse::<u64>() else {
                    continue;
                };
                count.into()
            }
            (Outer | Reply, "promptFeedback" | "stop_details" | "incomplete_details") => {
                object(raw, Status)
            }
            (Outer | Reply, "error") if raw.starts_with('{') => object(raw, Status),
            (Outer | Reply, "error")
            | (
                Status,
                "blockReason" | "category" | "explanation" | "reason" | "message" | "type" | "code"
                | "status",
            ) => status_value(raw),
            _ => continue,
        };
        projected.insert(key, v);
    }
    Value::Object(projected)
}

pub(super) fn read(raw: &[u8]) -> serde_json::Result<Value> {
    if raw.trim_ascii_start().first() != Some(&b'{') {
        // Valid non-object JSON carries no reply fields.
        serde_json::from_slice::<&RawValue>(raw)?;
        return Ok(Value::Null);
    }
    serde_json::from_slice(raw).map(|fields| project(fields, Shape::Outer))
}

pub(super) fn payload(protocol: Protocol, v: &Value) -> &Value {
    if protocol == Protocol::Gemini && v["response"].is_object() && v["error"].is_null() {
        &v["response"]
    } else {
        v
    }
}

pub(super) fn empty(protocol: Protocol, v: &Value) -> bool {
    let v = payload(protocol, v);
    // A compacted summary can be the only output and is opaque to the
    // ordinary text/tool checks. The client still needs that summary.
    Fault::empty(v)
        && !(protocol == Protocol::Responses
            && array(&v["output"]).iter().any(|item| {
                item["type"] == "compaction"
                    && item["content"].as_str().is_some_and(|s| !s.is_empty())
            }))
}
