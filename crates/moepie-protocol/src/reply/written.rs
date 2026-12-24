//! Native reply edits run after the normal model, signature and phase
//! repairs. There is no second SSE reader. Each input contains complete
//! records. Chat's wire scanner can also forward a long line in pieces.
mod chat;
mod gemini;
mod messages;
mod responses;
use super::{Error, kind::*};
use crate::{
    Protocol, sse,
    textcalls::{Call, Names, Stream},
};
use serde_json::{Value, json};

pub struct Written(Relay);
enum Relay {
    Chat(chat::Chat),
    Messages(messages::Blocks),
    Gemini(gemini::Candidates),
    Responses(responses::Items),
}

impl Written {
    pub fn new(protocol: Protocol, names: Names, id: &str) -> Option<Self> {
        if names.is_empty() {
            return None;
        }
        Some(Self(match protocol {
            Protocol::Chat => Relay::Chat(chat::Chat::new(names, id)),
            Protocol::Messages => Relay::Messages(messages::Blocks::new(names, id)),
            Protocol::Gemini => Relay::Gemini(gemini::Candidates::new(names)),
            Protocol::Responses => Relay::Responses(responses::Items::new(names, id)),
        }))
    }
    /// A Chat preview may end partway through the escape for `<`.
    pub fn possible(bytes: &[u8]) -> bool {
        bytes.contains(&b'<')
            || memchr::memmem::find(bytes, b"\\u003").is_some()
            || (1..5).any(|n| bytes.ends_with(&b"\\u003"[..n]))
    }
    pub fn whole(&mut self, bytes: Vec<u8>) -> Result<Vec<u8>, Error> {
        if !Self::possible(&bytes) {
            return Ok(bytes);
        }
        let changed = match &mut self.0 {
            Relay::Chat(t) => t.whole(&bytes)?,
            Relay::Messages(t) => t.whole(&bytes)?,
            Relay::Gemini(t) => t.rewrite(&bytes, true)?,
            Relay::Responses(t) => t.whole(&bytes)?,
        };
        Ok(changed.unwrap_or(bytes))
    }
    pub fn filter(&mut self, bytes: &mut Vec<u8>, end: bool) -> Result<(), Error> {
        let raw = std::mem::take(bytes);
        let result = self.records(&raw, end, bytes);
        if end || result.is_err() {
            match &mut self.0 {
                Relay::Chat(t) => t.release(bytes),
                Relay::Messages(t) => t.release(bytes),
                Relay::Gemini(t) => t.release(bytes),
                Relay::Responses(t) => t.release(bytes),
            }
        }
        result
    }
    fn records(&mut self, raw: &[u8], end: bool, out: &mut Vec<u8>) -> Result<(), Error> {
        if let Relay::Chat(t) = &mut self.0 {
            return t.read(raw, end, out);
        }
        let mut rest = raw;
        while let Some(i) = memchr::memmem::find(rest, b"\n\n") {
            let (record, next) = rest.split_at(i + 2);
            rest = next;
            let data = sse::data(record);
            let handled = match &mut self.0 {
                Relay::Chat(_) => unreachable!(),
                Relay::Messages(t) => t.event(record, &data, out)?,
                Relay::Gemini(t) => {
                    if let Some(changed) = t.rewrite(&data, false)? {
                        out.extend_from_slice(b"data: ");
                        out.extend(changed);
                        out.extend_from_slice(b"\n\n");
                        true
                    } else {
                        false
                    }
                }
                Relay::Responses(t) => t.event(record, &data, out)?,
            };
            if !handled {
                out.extend_from_slice(record);
            }
        }
        out.extend_from_slice(rest);
        Ok(())
    }
}

// Replacing just data preserves SSE id, retry and event fields.
fn replace(record: &[u8], out: &mut Vec<u8>, value: &Value) {
    super::native::write(
        out,
        &record[..record.len() - 1],
        Some(value.to_string().as_bytes()),
    );
}
fn send(out: &mut Vec<u8>, kind: &str, v: Value) {
    super::messages::send(out, kind, v);
}

fn whole_text(lane: &mut Stream, text: &str) -> Result<Option<(String, Vec<Call>)>, Error> {
    let mut prefix = lane.push(text.into())?;
    let last = lane.finish();
    prefix.push_str(&last.text);
    if prefix == text {
        return Ok(None);
    }
    Ok(Some((prefix, last.calls)))
}
