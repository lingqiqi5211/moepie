//! Wire-level handling for a Chat client talking to a native Chat provider.
//! Only the selected JSON strings change. In particular this preserves ordering,
//! number spellings and opaque tool arguments in the caller's original bytes.

use std::ops::Range;

use serde::Deserialize;
use serde_json::value::RawValue;

#[derive(Deserialize)]
struct Envelope<'a> {
    #[serde(borrow)]
    model: &'a RawValue,
    #[serde(borrow)]
    messages: Option<&'a RawValue>,
    #[serde(rename = "stream")]
    _stream: Option<bool>,
}

#[derive(Deserialize)]
struct Message<'a> {
    #[serde(borrow)]
    role: Option<&'a RawValue>,
}

pub struct Request<'a> {
    pub model: String,
    original: &'a [u8],
    envelope: Envelope<'a>,
}

impl<'a> Request<'a> {
    pub fn parse(body: &'a [u8]) -> Option<Self> {
        if body.trim_ascii_start().first() != Some(&b'{') {
            return None;
        }
        let envelope: Envelope<'_> = serde_json::from_slice(body).ok()?;
        let name: String = serde_json::from_str(envelope.model.get()).ok()?;
        let model = name.trim();
        if model.is_empty() {
            return None;
        }
        Some(Self {
            model: model.to_owned(),
            original: body,
            envelope,
        })
    }

    pub fn upstream(&self, model: &str) -> Vec<u8> {
        let body = self.original;
        let model_at = span(body, self.envelope.model);
        let name = serde_json::to_vec(model).expect("a JSON string");
        let mut changes = vec![(model_at, name.as_slice())];
        if let Some(messages) = self.envelope.messages
            && messages.get().contains("\"developer\"")
            && let Ok(messages) = serde_json::from_str::<Vec<Message<'_>>>(messages.get())
        {
            for role in messages.iter().filter_map(|m| m.role) {
                if role.get() == r#""developer""# {
                    changes.push((span(body, role), br#""system""#));
                }
            }
            changes.sort_unstable_by_key(|(range, _)| range.start);
        }
        let mut out = Vec::with_capacity(body.len());
        let mut start = 0;
        for (range, value) in changes {
            out.extend_from_slice(&body[start..range.start]);
            out.extend_from_slice(value);
            start = range.end;
        }
        out.extend_from_slice(&body[start..]);
        out
    }
}

// A borrowed RawValue is a slice of the input, including the quotes.
fn span(body: &[u8], value: &RawValue) -> Range<usize> {
    let start = value.get().as_ptr().addr() - body.as_ptr().addr();
    start..start + value.get().len()
}

// Wire replies can have very large tool outputs. Inspect only a bounded prefix
// of a JSON object or SSE line and leave the rest opaque.
const PREFIX: usize = 64 * 1024;

/// Restore the name the caller used in a JSON reply or each SSE data line.
/// A partial line may end inside a UTF-8 sequence, escape or CRLF pair.
pub struct Reply {
    model: Vec<u8>,
    sse: bool,
    pending: Vec<u8>,
    passthrough: bool,
}

impl Reply {
    pub fn new(model: &str, sse: bool) -> Self {
        Self {
            model: serde_json::to_vec(model).expect("a JSON string"),
            sse,
            pending: Vec::new(),
            passthrough: false,
        }
    }

    pub fn push(&mut self, chunk: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        if self.sse {
            for line in chunk.split_inclusive(|&b| b == b'\n') {
                self.part(line, line.ends_with(b"\n"), &mut out);
            }
        } else {
            self.part(chunk, false, &mut out);
        }
        out
    }

    fn part(&mut self, chunk: &[u8], end: bool, out: &mut Vec<u8>) {
        if self.passthrough {
            out.extend_from_slice(chunk);
        } else {
            let take = chunk.len().min(PREFIX - self.pending.len());
            self.pending.extend_from_slice(&chunk[..take]);
            if end || self.pending.len() == PREFIX {
                self.flush(out);
                out.extend_from_slice(&chunk[take..]);
                self.passthrough = true;
            }
        }
        if end {
            self.passthrough = false;
        }
    }

    pub fn finish(mut self) -> Vec<u8> {
        let mut out = Vec::new();
        self.flush(&mut out);
        out
    }

    fn flush(&mut self, out: &mut Vec<u8>) {
        let line = &self.pending;
        let json = if self.sse {
            line.strip_prefix(b"data:")
        } else {
            Some(line.as_slice())
        };
        if let Some(json) = json
            && json.trim_ascii_start().first() == Some(&b'{')
            && let Some(value) = response_model(json)
        {
            let at = span(line, value);
            out.extend_from_slice(&line[..at.start]);
            out.extend_from_slice(&self.model);
            out.extend_from_slice(&line[at.end..]);
        } else {
            out.extend_from_slice(line);
        }
        self.pending.clear();
    }
}

// Stop at the first top-level model. The remainder need not even be present
// yet and a nested "model" in a tool call must never be edited.
fn response_model(prefix: &[u8]) -> Option<&RawValue> {
    use serde::de::{Deserializer, IgnoredAny, MapAccess, Visitor};

    struct Find<'a, 'de>(&'a mut Option<&'de RawValue>);
    impl<'de> Visitor<'de> for Find<'_, 'de> {
        type Value = ();

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("Chat response object")
        }

        fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<(), M::Error> {
            while let Some(key) = map.next_key::<String>()? {
                if key == "model" {
                    let value = map.next_value::<&RawValue>()?;
                    if value.get().starts_with('"') {
                        *self.0 = Some(value);
                    }
                    break;
                }
                map.next_value::<IgnoredAny>()?;
            }
            Ok(())
        }
    }
    let mut found = None;
    // serde expects the closing brace even on early return. Only the field
    // read successfully before that point is of interest here.
    let _ = serde_json::Deserializer::from_slice(prefix).deserialize_map(Find(&mut found));
    found
}
