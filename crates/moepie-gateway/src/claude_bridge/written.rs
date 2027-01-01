//! Claude Code is the only authority for calls made in a subscription run.
use serde_json::Value;

pub(super) const ASK: &str = "Your last message wrote tool calls out as text instead of calling the tools. Text like that runs nothing: no tool ran, and the user doesn't see those lines. Make the calls with your tools now.";
pub(super) const HISTORY_NOTE: &str = "The tool call and tool result entries above record calls made earlier. Writing such an entry calls nothing: call a tool only with the tool itself.";

const OPENINGS: [&[u8]; 3] = [b"[tool call ", b"<invoke name=", b"<function_calls>"];

/// Locate the start of the first written call, including its indentation.
/// Adjacent text blocks can break anywhere in the opening or preceding line.
pub(super) fn line(message: &Value) -> Option<(usize, usize)> {
    let mut start = None;
    let mut midline = false;
    let mut opening = Vec::new();
    for (index, block) in message["content"].as_array()?.iter().enumerate() {
        if block["type"] != "text" {
            continue;
        }
        for (offset, byte) in block["text"].as_str()?.bytes().enumerate() {
            if byte == b'\n' {
                start = None;
                midline = false;
                opening.clear();
            } else if !midline {
                start.get_or_insert((index, offset));
                if !opening.is_empty() || !matches!(byte, b' ' | b'\t') {
                    opening.push(byte);
                    if OPENINGS.contains(&opening.as_slice()) {
                        return start;
                    }
                    midline = !OPENINGS.iter().any(|prefix| prefix.starts_with(&opening));
                }
            }
        }
    }
    None
}

/// Keep text preceding the written calls and preserve structured blocks.
pub(super) fn trim(message: &mut Value, (index, offset): (usize, usize)) {
    let blocks = message["content"]
        .as_array_mut()
        .expect("found a text block");
    if offset != 0 {
        let text = blocks[index]["text"].as_str().expect("found a text offset");
        blocks[index]["text"] = text[..offset].into();
    }
    let tail = blocks.split_off(index + usize::from(offset != 0));
    blocks.extend(tail.into_iter().filter(|block| block["type"] != "text"));
}

pub(super) struct Previous {
    pub content: Value,
    pub usage: Value,
}

impl Previous {
    pub(super) fn prepend(&self, message: &mut Value) {
        if let (Some(prefix), Some(content)) =
            (self.content.as_array(), message["content"].as_array_mut())
        {
            content.splice(..0, prefix.iter().cloned());
        }
        let mut usage = message["usage"].take();
        if !usage.is_object() {
            usage = serde_json::json!({});
        }
        for key in super::records::USAGE {
            if let Some(earlier) = super::records::usage_count(&self.usage, key) {
                let current = super::records::usage_count(&usage, key).unwrap_or_default();
                usage[key] = current.saturating_add(earlier).into();
            }
        }
        let mut creation = usage
            .as_object_mut()
            .and_then(|object| object.remove("cache_creation"))
            .and_then(|value| match value {
                Value::Object(object) => Some(object),
                _ => None,
            })
            .unwrap_or_default();
        for key in ["ephemeral_5m_input_tokens", "ephemeral_1h_input_tokens"] {
            if let Some(earlier) = self.usage["cache_creation"][key].as_u64() {
                let current = creation
                    .get(key)
                    .and_then(Value::as_u64)
                    .unwrap_or_default();
                creation.insert(key.into(), current.saturating_add(earlier).into());
            }
        }
        if !creation.is_empty() {
            usage["cache_creation"] = Value::Object(creation);
        }
        message["usage"] = usage;
    }
}
