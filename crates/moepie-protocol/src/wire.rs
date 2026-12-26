//! An argument object is JSON *text* in the IR. Never let serde_json::Value
//! round its numbers or reorder its keys. Inspect only protocol call fields,
//! never identically named fields inside a schema or a tool argument.
use crate::{
    Protocol,
    chat::span,
    messages::{Fields, field},
};
use serde_json::{Value, value::RawValue};
use std::ops::Range;

pub(crate) mod images;
type Edits = Vec<(Range<usize>, Vec<u8>)>;

fn object(raw: &RawValue) -> Fields<'_> {
    serde_json::from_str(raw.get()).unwrap_or_default()
}

fn list<'a>(fields: &Fields<'a>, key: &str) -> Vec<&'a RawValue> {
    fields
        .get(key)
        .and_then(|v| serde_json::from_str(v.get()).ok())
        .unwrap_or_default()
}

pub(crate) fn visit(root: &Fields<'_>, kind: Protocol, mut call: impl FnMut(&RawValue)) {
    let mut arg = |m: &Fields<'_>, key: &str| {
        if let Some(value) = m.get(key) {
            call(value)
        }
    };
    match kind {
        Protocol::Gemini => {
            let mut content = |c: &RawValue| {
                for p in list(&object(c), "parts") {
                    let p = object(p);
                    if let Some(f) = p.get("functionCall").or_else(|| p.get("function_call")) {
                        arg(&object(f), "args");
                    }
                }
            };
            for c in list(root, "contents") {
                content(c);
            }
            for root in [Some(root), root.get("response").map(|r| object(r)).as_ref()]
                .into_iter()
                .flatten()
            {
                for c in list(root, "candidates") {
                    if let Some(v) = object(c).get("content") {
                        content(v);
                    }
                }
            }
        }
        Protocol::Messages => {
            let mut block = |b: &RawValue| {
                let b = object(b);
                if field(&b, "type") == "tool_use" {
                    arg(&b, "input")
                }
            };
            if let Some(b) = root.get("content_block") {
                block(b);
            }
            for b in list(root, "content") {
                block(b);
            }
            for m in list(root, "messages") {
                for b in list(&object(m), "content") {
                    block(b);
                }
            }
        }
        Protocol::Chat => {
            let mut message = |m: &RawValue| {
                for t in list(&object(m), "tool_calls") {
                    let t = object(t);
                    if let Some(f) = t.get("function") {
                        arg(&object(f), "arguments")
                    }
                }
            };
            for m in list(root, "messages") {
                message(m);
            }
            for c in list(root, "choices") {
                let c = object(c);
                if let Some(m) = c.get("message").or_else(|| c.get("delta")) {
                    message(m);
                }
            }
        }
        Protocol::Responses => {
            let mut item = |v: &RawValue| {
                let i = object(v);
                if field(&i, "type") == "function_call" {
                    arg(&i, "arguments")
                }
            };
            for k in ["input", "output"] {
                for v in list(root, k) {
                    item(v);
                }
            }
            if let Some(v) = root.get("item") {
                item(v);
            }
            if let Some(r) = root.get("response") {
                for v in list(&object(r), "output") {
                    item(v);
                }
            }
            if field(root, "type") == crate::reply::kind::ARGS_DONE {
                arg(root, "arguments");
            }
        }
    }
}

pub(crate) fn apply(body: &[u8], changes: Edits) -> Vec<u8> {
    try_apply(body, changes).unwrap_or_else(|| body.to_vec())
}

fn try_apply(body: &[u8], mut changes: Edits) -> Option<Vec<u8>> {
    // Insert before renaming the first key. Stable ties preserve insertion order.
    changes.sort_by_key(|(range, _)| (range.start, range.end));
    let mut out = Vec::with_capacity(body.len());
    let mut start = 0;
    for (range, value) in changes {
        if range.start > range.end || range.end > body.len() {
            return None;
        }
        out.extend_from_slice(body.get(start..range.start)?);
        out.extend_from_slice(&value);
        start = range.end;
    }
    out.extend_from_slice(&body[start..]);
    Some(out)
}

// Results become model-visible text. Re-encode each JSON string (including
// keys), but copy other tokens verbatim to preserve number spelling and order.
// RawValue has already checked the structure, so this is a single linear pass.
fn result_text(raw: &RawValue) -> serde_json::Result<String> {
    let mut input = raw.get();
    let mut out = String::with_capacity(input.len());
    while !input.is_empty() {
        let n = input.find('"').unwrap_or(input.len());
        out.extend(input[..n].chars().filter(|c| !c.is_ascii_whitespace()));
        input = &input[n..];
        if !input.is_empty() {
            let mut strings = serde_json::Deserializer::from_str(input).into_iter::<String>();
            let s = strings.next().expect("opening quote")?;
            out.push_str(&serde_json::to_string(&s)?);
            input = &input[strings.byte_offset()..];
        }
    }
    Ok(out)
}

fn results(data: &[u8], root: &Fields<'_>, edits: &mut Edits) -> serde_json::Result<()> {
    for c in list(root, "contents") {
        for p in list(&object(c), "parts") {
            let p = object(p);
            let Some(fr) = p
                .get("functionResponse")
                .or_else(|| p.get("function_response"))
            else {
                continue;
            };
            let f = object(fr);
            let Some(mut raw) = f.get("response").copied() else {
                continue;
            };
            let fields = object(raw);
            if fields.len() == 1
                && let Some(inner) = fields.get("error").or_else(|| fields.get("output"))
            {
                raw = inner;
            }
            if !raw.get().starts_with('"') && raw.get() != "null" {
                edits.push((span(data, raw), serde_json::to_vec(&result_text(raw)?)?));
            }
        }
    }
    Ok(())
}

pub(crate) fn parse(data: &[u8], kind: Protocol) -> serde_json::Result<Value> {
    let marker = match kind {
        Protocol::Messages => b"tool_use".as_slice(),
        Protocol::Gemini => b"args",
        _ => b"\"arguments\"",
    };
    let results_present =
        kind == Protocol::Gemini && memchr::memmem::find(data, b"esponse\"").is_some();
    if !results_present && memchr::memmem::find(data, marker).is_none() {
        return serde_json::from_slice(data);
    }
    let root: Fields = serde_json::from_slice(data)?;
    let mut changes = Vec::new();
    if results_present {
        results(data, &root, &mut changes)?;
    }
    visit(&root, kind, |raw| {
        // A Gemini client (including Interactions) can supply a non-object
        // argument. Preserve its spelling for the builder's `input` fallback.
        let literal = kind == Protocol::Gemini
            && root.contains_key("contents")
            && !raw.get().starts_with('"')
            && raw.get() != "null";
        if raw.get().starts_with('{') || literal {
            changes.push((
                span(data, raw),
                serde_json::to_vec(raw.get()).expect("argument text"),
            ));
        }
    });
    if changes.is_empty() {
        serde_json::from_slice(data)
    } else {
        serde_json::from_slice(&apply(data, changes))
    }
}

/// The Messages builder keeps `input` as a string up to this last step.
/// Check both the JSON and its root type before splicing the original bytes.
pub(crate) fn messages(value: &Value) -> Option<Vec<u8>> {
    objects(value, Protocol::Messages)
}

pub(crate) fn objects(value: &Value, kind: Protocol) -> Option<Vec<u8>> {
    let bytes = serde_json::to_vec(value).ok()?;
    if kind == Protocol::Messages && memchr::memmem::find(&bytes, b"tool_use").is_none() {
        return Some(bytes);
    }
    let root: Fields = serde_json::from_slice(&bytes).ok()?;
    let mut edits = Vec::new();
    let mut valid = true;
    visit(&root, kind, |raw| {
        if let Ok(s) = serde_json::from_str::<String>(raw.get()) {
            if !s.trim_start().starts_with('{') || serde_json::from_str::<&RawValue>(&s).is_err() {
                valid = false;
                return;
            }
            edits.push((span(&bytes, raw), s.into_bytes()));
        }
    });
    if !valid {
        return None;
    }
    try_apply(&bytes, edits)
}

#[cfg(test)]
#[path = "../../../tests/unit-rust/src/private/wire.rs"]
mod tests;
