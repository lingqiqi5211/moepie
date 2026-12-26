//! Walk only image positions in the wire format. Tool arguments, schemas and
//! provider extensions stay byte-for-byte intact, even on native passthrough.
use super::{Edits, Fields, Protocol, field, list, object, span, try_apply};
use memchr::memmem::find;

#[derive(Debug, PartialEq, Eq)]
pub enum TextOnly {
    Original,
    Omitted(Vec<u8>),
    Current,
}

pub fn text_only(protocol: Protocol, body: &[u8]) -> TextOnly {
    let (key, needle) = match protocol {
        Protocol::Chat => ("messages", "image_url"),
        Protocol::Messages => ("messages", "image"),
        Protocol::Responses => ("input", "input_image"),
        Protocol::Gemini => ("contents", "inlineData"),
    };
    if find(body, needle.as_bytes()).is_none()
        && find(body, br"\u").is_none()
        && !(protocol == Protocol::Gemini && find(body, b"fileData").is_some())
    {
        return TextOnly::Original;
    }
    let Ok(root) = serde_json::from_slice::<Fields<'_>>(body) else {
        return TextOnly::Original;
    };
    let turns = list(&root, key);
    let mut walk = Walk {
        protocol,
        body,
        edits: vec![],
    };
    for (i, raw) in turns.iter().enumerate() {
        let turn = object(raw);
        let (field_name, tool) = match protocol {
            Protocol::Responses
                if matches!(
                    field(&turn, "type").as_str(),
                    "function_call_output" | "custom_tool_call_output"
                ) =>
            {
                ("output", true)
            }
            Protocol::Chat => ("content", field(&turn, "role") == "tool"),
            Protocol::Gemini => ("parts", false),
            _ => ("content", false),
        };
        if !walk.blocks(&turn, field_name, !tool && i + 1 == turns.len(), 0) {
            return TextOnly::Current;
        }
    }
    if walk.edits.is_empty() {
        TextOnly::Original
    } else {
        try_apply(body, walk.edits).map_or(TextOnly::Current, TextOnly::Omitted)
    }
}
struct Walk<'a> {
    protocol: Protocol,
    body: &'a [u8],
    edits: Edits,
}
impl Walk<'_> {
    fn blocks(&mut self, turn: &Fields<'_>, key: &str, current: bool, depth: u8) -> bool {
        if depth > 32 {
            return false;
        }
        for raw in list(turn, key) {
            let part = object(raw);
            let kind = field(&part, "type");
            if image(self.protocol, &kind, &part) {
                if current {
                    return false;
                }
                let replacement:&[u8]=match self.protocol {
                    Protocol::Responses=>br#"{"type":"input_text","text":"[Image omitted: this model accepts text only.]"}"#,
                    Protocol::Gemini=>br#"{"text":"[Image omitted: this model accepts text only.]"}"#,
                    _=>br#"{"type":"text","text":"[Image omitted: this model accepts text only.]"}"#,
                };
                self.edits
                    .push((span(self.body, raw), replacement.to_vec()));
            } else if self.protocol == Protocol::Messages && kind == "tool_result" {
                if !self.blocks(&part, "content", false, depth + 1) {
                    return false;
                }
            } else if self.protocol == Protocol::Gemini
                && let Some(fr) = part.get("functionResponse")
                && !self.blocks(&object(fr), "parts", false, depth + 1)
            {
                return false;
            }
        }
        true
    }
}
fn image(protocol: Protocol, kind: &str, p: &Fields<'_>) -> bool {
    match protocol {
        Protocol::Messages => kind == "image",
        Protocol::Chat => kind == "image_url",
        Protocol::Responses => kind == "input_image",
        Protocol::Gemini => {
            p.get("inlineData")
                .is_some_and(|v| field(&object(v), "mimeType").starts_with("image/"))
                || p.get("fileData").is_some_and(|v| {
                    let mime = field(&object(v), "mimeType");
                    mime.is_empty() || mime.starts_with("image/")
                })
        }
    }
}
