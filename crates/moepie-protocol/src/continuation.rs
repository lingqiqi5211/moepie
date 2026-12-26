//! Responses history stays in the client's wire format, outside the IR.
//! Share immutable turns, never a slice of a potentially much larger request.
use crate::sse;
use serde::{
    Deserialize,
    de::{IgnoredAny, SeqAccess, Visitor},
};
use serde_json::value::RawValue;
use std::{collections::BTreeMap, fmt, sync::Arc};

#[derive(Clone, Default)]
pub struct Items {
    raw: Arc<str>,
    pub count: usize,
}

impl Items {
    pub fn bytes(&self) -> &str {
        &self.raw
    }
    pub fn array(raw: &str) -> Option<Self> {
        let raw = raw.trim_ascii();
        let inner = raw.strip_prefix('[')?.strip_suffix(']')?.trim_ascii();
        let mut read = serde_json::Deserializer::from_str(raw);
        let count = serde::Deserializer::deserialize_seq(&mut read, Count).ok()?;
        read.end().ok()?;
        Some(Self {
            raw: inner.into(),
            count,
        })
    }
    pub fn from_items<'a>(items: impl Iterator<Item = &'a RawValue>) -> Self {
        let mut raw = String::new();
        let mut count = 0;
        for item in items {
            if count > 0 {
                raw.push(',');
            }
            raw.push_str(item.get());
            count += 1;
        }
        Self {
            raw: raw.into(),
            count,
        }
    }
}
// Counting with a visitor avoids allocating a pointer per element for long
// arrays. The second pass for a native delta needs only the suffix.
struct Count;
impl<'de> Visitor<'de> for Count {
    type Value = usize;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an input array")
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<usize, A::Error> {
        let mut n = 0;
        while seq.next_element::<IgnoredAny>()?.is_some() {
            n += 1;
        }
        Ok(n)
    }
}

// Share the exact expansion with the conversation digest without requiring
// a second copy of a potentially large string input.
pub(crate) fn user_message(raw: &str) -> [&str; 3] {
    [r#"{"type":"message","role":"user","content":"#, raw, "}"]
}

pub struct Input<'a>(BTreeMap<String, &'a RawValue>);
impl<'a> Input<'a> {
    pub fn parse(body: &'a [u8]) -> Option<Self> {
        serde_json::from_slice(body).ok().map(Self)
    }
    pub fn field(&self, key: &str) -> Option<&'a str> {
        self.0.get(key).map(|v| v.get())
    }
    pub fn previous(&self) -> Option<String> {
        let raw = self.field("previous_response_id")?;
        (raw != "null").then(|| serde_json::from_str(raw).unwrap_or_default())
    }
    pub fn store(&self) -> bool {
        !matches!(self.field("store"), Some("false" | "null"))
    }
    pub fn fresh(&self) -> Option<Items> {
        let raw = self.field("input")?;
        if raw.starts_with('"') {
            return Some(Items {
                raw: user_message(raw).concat().into(),
                count: 1,
            });
        }
        Items::array(raw)
    }
    pub fn expand(&self, items: &[Items], socket: bool, limit: usize) -> Option<Vec<u8>> {
        self.rewrite(
            items.iter().filter(|v| v.count != 0).map(Items::bytes),
            socket,
            None,
            limit,
        )
    }
    /// Emit the reconstructed POST directly into the gateway's bounded buffer.
    /// Stop immediately if the caller cannot admit the next chunk.
    pub fn write_socket<E>(
        &self,
        items: &[Items],
        write: impl FnMut(&[u8]) -> Result<(), E>,
    ) -> Result<(), E> {
        self.emit(
            items.iter().filter(|v| v.count != 0).map(Items::bytes),
            true,
            None,
            write,
        )
    }
    pub fn delta(&self, id: &str, total: usize, fresh: usize) -> Option<Vec<u8>> {
        if !self.store() || fresh > total {
            return None;
        }
        let source = self.field("input")?;
        let mut read = serde_json::Deserializer::from_str(source);
        let raw = serde::Deserializer::deserialize_seq(
            &mut read,
            Tail {
                total,
                fresh,
                source,
            },
        )
        .ok()??;
        self.rewrite(raw.into_iter(), false, Some(id), usize::MAX)
    }
    fn rewrite<'b>(
        &self,
        items: impl Iterator<Item = &'b str>,
        socket: bool,
        previous: Option<&str>,
        limit: usize,
    ) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        self.emit(items, socket, previous, |part| {
            if part.len() > limit - out.len() {
                return Err(());
            }
            out.extend_from_slice(part);
            Ok(())
        })
        .ok()?;
        Some(out)
    }
    fn emit<'b, E>(
        &self,
        items: impl Iterator<Item = &'b str>,
        socket: bool,
        previous: Option<&str>,
        mut write: impl FnMut(&[u8]) -> Result<(), E>,
    ) -> Result<(), E> {
        write(br#"{"input":["#)?;
        for (i, item) in items.enumerate() {
            if i != 0 {
                write(b",")?;
            }
            write(item.as_bytes())?;
        }
        write(b"]")?;
        if let Some(id) = previous {
            write(br#","previous_response_id":"#)?;
            quoted(id, &mut write)?;
        }
        for (k, v) in &self.0 {
            if matches!(k.as_str(), "input" | "previous_response_id")
                || (socket && matches!(k.as_str(), "type" | "generate"))
            {
                continue;
            }
            write(b",")?;
            quoted(k, &mut write)?;
            write(b":")?;
            write(v.get().as_bytes())?;
        }
        write(b"}")
    }
}

// Stream JSON escapes to the same sink as the values. Field names are
// client supplied too, so even a length-only pass must not copy them.
fn quoted<E>(value: &str, mut write: impl FnMut(&[u8]) -> Result<(), E>) -> Result<(), E> {
    struct Sink<F>(F);
    impl<F: FnMut(&[u8]) -> std::io::Result<usize>> std::io::Write for Sink<F> {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            (self.0)(bytes)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut failure = None;
    let sink = Sink(|part: &[u8]| match write(part) {
        Ok(()) => Ok(part.len()),
        Err(error) => {
            failure = Some(error);
            Err(std::io::ErrorKind::Other.into())
        }
    });
    // Serializing a string can only fail if the writer refused a chunk.
    match serde_json::to_writer(sink, value) {
        Ok(()) => Ok(()),
        Err(_) => Err(failure.expect("string writer error")),
    }
}

struct Tail<'a> {
    total: usize,
    fresh: usize,
    source: &'a str,
}
impl<'de> Visitor<'de> for Tail<'de> {
    type Value = Option<Option<&'de str>>;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an input array")
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let mut out = None;
        let mut n = 0;
        while let Some(v) = seq.next_element::<&RawValue>()? {
            if n == self.total - self.fresh {
                let pos = crate::chat::span(self.source.as_bytes(), v).start;
                out = Some(self.source[pos..self.source.len() - 1].trim_ascii_end());
            }
            n += 1;
        }
        Ok((n == self.total).then_some(out))
    }
}

fn null_default<'de, T: Deserialize<'de> + Default, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<T, D::Error> {
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

#[derive(Deserialize)]
pub struct Response<'a> {
    #[serde(default, deserialize_with = "null_default")]
    pub id: String,
    #[serde(default, deserialize_with = "null_default")]
    pub status: String,
    #[serde(default, deserialize_with = "null_default")]
    pub object: String,
    #[serde(borrow)]
    pub output: Option<&'a RawValue>,
}
impl Response<'_> {
    pub fn items(&self) -> Option<Items> {
        self.output
            .map_or_else(|| Some(Items::default()), |v| Items::array(v.get()))
    }
}

#[derive(Deserialize)]
pub struct Event<'a> {
    #[serde(default, rename = "type")]
    pub kind: String,
    #[serde(borrow)]
    pub response: Option<Response<'a>>,
    #[serde(borrow)]
    pub item: Option<&'a RawValue>,
    #[serde(default, deserialize_with = "null_default")]
    pub output_index: usize,
}

#[derive(Default)]
pub struct Events(sse::Frames);
impl Events {
    pub fn feed(
        &mut self,
        chunk: Option<&[u8]>,
        mut emit: impl FnMut(&str, Vec<u8>),
    ) -> Result<(), crate::reply::Error> {
        self.0.read(chunk, |record| {
            let sse::Event { name, data } = sse::event(record, sse::Format::Lines);
            if !data.trim_ascii().is_empty() && data.trim_ascii() != b"[DONE]" {
                emit(name.unwrap_or_default().trim(), data.into_owned());
            }
            Ok(false)
        })
    }
}
