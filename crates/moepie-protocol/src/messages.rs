//! Messages wire edits. A repair may move an opaque block, but must never
//! deserialize its contents into numbers, re-escape a signature or drop fields.
use crate::{chat::span, request::history::MISSING};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};

pub(crate) const MARK: &str = "magpie-claude1:";

pub(crate) fn seal(block: &str) -> String {
    format!("{MARK}{}", STANDARD.encode(block))
}

pub(crate) fn unseal(value: &str) -> Option<serde_json::Value> {
    let bytes = STANDARD.decode(value.strip_prefix(MARK)?).ok()?;
    let b: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    match crate::string(&b["type"]) {
        "thinking" if !crate::string(&b["signature"]).is_empty() => Some(b),
        "redacted_thinking" if !crate::string(&b["data"]).is_empty() => Some(b),
        _ => None,
    }
}
use serde_json::{json, value::RawValue};
use std::collections::{HashMap, HashSet};

pub(crate) fn call_id(id: &str) -> String {
    if !id.starts_with("mp_")
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
    {
        id.into()
    } else {
        format!("mp_{}", URL_SAFE_NO_PAD.encode(id))
    }
}

pub(crate) fn original_id(id: &str) -> String {
    if let Some(s) = id.strip_prefix("mp_")
        && let Ok(bytes) = URL_SAFE_NO_PAD.decode(s)
        && let Ok(raw) = String::from_utf8(bytes)
        && !raw.is_empty()
        && call_id(&raw) == id
    {
        return raw;
    }
    id.into()
}

pub(crate) type Fields<'a> = HashMap<String, &'a RawValue>;

pub(crate) fn field(obj: &Fields<'_>, key: &str) -> String {
    obj.get(key)
        .and_then(|v| serde_json::from_str(v.get()).ok())
        .unwrap_or_default()
}

pub(crate) fn replace(raw: &str, old: &RawValue, new: &str) -> String {
    let mut out = raw.to_owned();
    out.replace_range(span(raw.as_bytes(), old), new);
    out
}

fn list(items: Vec<String>) -> String {
    format!("[{}]", items.join(","))
}

fn as_text(text: &str) -> String {
    let text = if text.trim().is_empty() {
        "Tool result received."
    } else {
        text
    };
    json!({"type":"text","text":text}).to_string()
}

fn orphan(block: &Fields<'_>, rest: &mut Vec<String>) {
    if block.get("is_error").is_some_and(|v| v.get() == "true") {
        rest.push(as_text("[Tool error]\n"));
    }
    if let Some(value) = block.get("content")
        && let Ok(parts) = serde_json::from_str::<Vec<&RawValue>>(value.get())
        && !parts.is_empty()
    {
        rest.extend(parts.into_iter().map(|b| b.get().to_owned()));
    } else {
        rest.push(as_text(&field(block, "content")));
    }
}

#[derive(Default)]
struct Batch {
    calls: Vec<String>,
    open: HashSet<String>,
    held: Vec<String>,
}

impl Batch {
    fn missing(&mut self) -> Vec<String> {
        self.calls
            .drain(..)
            .filter(|id| self.open.remove(id))
            .map(|id| {
                json!({"type":"tool_result","tool_use_id":id,"content":MISSING,"is_error":true})
                    .to_string()
            })
            .collect()
    }

    fn close(&mut self, messages: &mut Vec<String>) -> bool {
        let missing = self.missing();
        let changed = !missing.is_empty();
        if changed {
            messages.push(format!(r#"{{"role":"user","content":{}}}"#, list(missing)));
        }
        messages.append(&mut self.held);
        changed
    }

    // Keep thinking blocks in their original order relative to each call.
    fn assistant(&mut self, content: &RawValue) -> Option<String> {
        let blocks: Vec<&RawValue> = serde_json::from_str(content.get()).ok()?;
        let (mut head, mut calls) = (Vec::new(), Vec::new());
        let mut moved = false;
        for raw in blocks {
            let b: Fields = serde_json::from_str(raw.get()).unwrap_or_default();
            let kind = field(&b, "type");
            if kind == "tool_use" {
                let id = field(&b, "id");
                self.open.insert(id.clone());
                self.calls.push(id);
                calls.push(raw.get().to_owned());
            } else if !calls.is_empty() && matches!(kind.as_str(), "thinking" | "redacted_thinking")
            {
                calls.push(raw.get().to_owned());
            } else {
                if !calls.is_empty() {
                    moved = true;
                    if kind == "text" && field(&b, "text").trim().is_empty() {
                        continue;
                    }
                }
                head.push(raw.get().to_owned());
            }
        }
        moved.then(|| {
            head.extend(calls);
            list(head)
        })
    }

    fn user(&mut self, content: &RawValue) -> Option<String> {
        let mut changed = false;
        let (mut results, mut rest) = (Vec::new(), Vec::new());
        let mut answered = HashSet::new();
        if let Ok(blocks) = serde_json::from_str::<Vec<&RawValue>>(content.get()) {
            for raw in blocks {
                let b: Fields = serde_json::from_str(raw.get()).unwrap_or_default();
                if field(&b, "type") != "tool_result" {
                    rest.push(raw.get().to_owned());
                    continue;
                }
                let id = field(&b, "tool_use_id");
                if self.open.remove(&id) {
                    changed |= !rest.is_empty();
                    answered.insert(id);
                    results.push(raw.get().to_owned());
                } else {
                    changed = true;
                    if !answered.contains(&id) {
                        orphan(&b, &mut rest);
                    }
                }
            }
        } else if !self.open.is_empty() {
            let s: String = serde_json::from_str(content.get()).ok()?;
            rest.push(as_text(&s));
        }
        changed |= !self.open.is_empty();
        results.extend(self.missing());
        changed.then(|| {
            results.extend(rest);
            list(results)
        })
    }
}

/// Return None for a valid history. Even whitespace between blocks then stays intact.
pub(crate) fn pair(raw: &str) -> Option<Vec<u8>> {
    if !raw.contains("\"tool_use\"") && !raw.contains("\"tool_result\"") {
        return None;
    }
    let messages: Vec<&RawValue> = serde_json::from_str(raw).ok()?;
    let mut batch = Batch::default();
    let mut out = Vec::new();
    let mut changed = false;
    for message in messages {
        let m: Fields = serde_json::from_str(message.get()).ok()?;
        let content = *m.get("content")?;
        let role = field(&m, "role");
        let next = match role.as_str() {
            "system" | "developer" if !batch.open.is_empty() => {
                batch.held.push(message.get().to_owned());
                changed = true;
                continue;
            }
            "assistant" => {
                changed |= batch.close(&mut out);
                batch.assistant(content)
            }
            _ => batch.user(content),
        };
        if let Some(value) = next {
            changed = true;
            out.push(replace(message.get(), content, &value));
        } else {
            out.push(message.get().to_owned());
        }
        out.append(&mut batch.held);
    }
    changed |= batch.close(&mut out);
    changed.then(|| list(out).into_bytes())
}
