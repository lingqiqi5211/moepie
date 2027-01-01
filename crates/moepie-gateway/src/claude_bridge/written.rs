//! Claude Code is the only authority for calls made in a subscription run.
use super::records::Counters;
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
        let mut previous = Counters::default();
        previous.observe(&self.usage);
        previous.add_since(&Counters::default(), message);
    }
}
