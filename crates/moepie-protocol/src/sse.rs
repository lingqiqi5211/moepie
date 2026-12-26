//! Frame complete SSE records as bytes. UTF-8 decoding belongs after framing.
use crate::reply::{Error, LIMIT};
use std::{borrow::Cow, ops::Range};

#[derive(Default)]
#[doc(hidden)]
pub struct Frames {
    line_start: usize,
    record: Vec<u8>,
    cr: bool,
}

impl Frames {
    /// A reset may have happened between the last JSON value and its
    /// separator. Only salvage a whole nonterminal object. A truncated
    /// line or a protocol terminator must never turn the reset into success.
    pub fn recoverable(&self) -> bool {
        serde_json::from_slice::<serde_json::Value>(&data(&self.record)).is_ok_and(|v| {
            let has_reason = |value: &serde_json::Value| {
                value["stop_reason"].as_str().is_some_and(|s| !s.is_empty())
            };
            v.is_object()
                && !(v["type"] == crate::reply::kind::MESSAGE_DELTA
                    && (has_reason(&v["delta"]) || has_reason(&v)))
                && !matches!(
                    crate::string(&v["type"]),
                    crate::reply::kind::COMPLETED
                        | crate::reply::kind::INCOMPLETE
                        | crate::reply::kind::MESSAGE_STOP
                )
        })
    }

    /// None means clean EOF. Dispatch the last record even without a blank
    /// line. A transport failure must never flush a partial record this way.
    pub fn read(
        &mut self,
        chunk: Option<&[u8]>,
        mut emit: impl FnMut(&[u8]) -> Result<bool, Error>,
    ) -> Result<(), Error> {
        let mut bytes = chunk.unwrap_or(b"\n\n");
        while !bytes.is_empty() {
            if self.cr {
                self.cr = false;
                if bytes[0] == b'\n' {
                    bytes = &bytes[1..];
                    continue;
                }
            }
            let n = memchr::memchr2(b'\r', b'\n', bytes).unwrap_or(bytes.len());
            if n > 0 && self.record.len() + n > LIMIT {
                return Err(Error::Limit);
            }
            // Leave room for the final newline without doubling a 64 MiB buffer.
            if self.record.capacity() >= LIMIT / 2
                && self.record.len() + n + 1 > self.record.capacity()
            {
                self.record.reserve_exact(LIMIT + 1 - self.record.len());
            }
            self.record.extend_from_slice(&bytes[..n]);
            if n == bytes.len() {
                break;
            }
            self.cr = bytes[n] == b'\r';
            bytes = &bytes[n + 1..];
            if self.record.len() == self.line_start {
                if !self.record.is_empty() {
                    let stop = emit(&self.record);
                    self.record.clear();
                    self.line_start = 0;
                    // Don't pin an image for the remaining life of the stream.
                    if self.record.capacity() > 1024 * 1024 {
                        self.record = Vec::new();
                    }
                    if stop? {
                        break;
                    }
                }
            } else {
                self.record.push(b'\n');
                self.line_start = self.record.len();
            }
        }
        Ok(())
    }
}

/// Visit every record received so far, including an unfinished last one.
/// Return true to stop.
pub fn records(raw: &[u8], mut visit: impl FnMut(&[u8]) -> bool) {
    let mut frames = Frames::default();
    let mut done = false;
    for chunk in [Some(raw), None] {
        let read = frames.read(chunk, |record| {
            done = visit(record);
            Ok(done)
        });
        if done || read.is_err() {
            return;
        }
    }
}

pub(crate) fn check_error(record: &[u8], data: &[u8]) -> Result<(), Error> {
    if fields(record).any(|f| matches!(f, Field::Name(Some("error")))) {
        let error = serde_json::from_slice(data).unwrap_or_else(|_| {
            serde_json::Value::String(String::from_utf8_lossy(data).into_owned())
        });
        crate::reply::check_failure(&error)?;
        return Err(Error::Failed(Box::new(error)));
    }
    Ok(())
}

enum Field<'a> {
    Name(Option<&'a str>),
    Data(&'a [u8]),
}
fn fields(raw: &[u8]) -> impl Iterator<Item = Field<'_>> {
    raw.split(|&b| b == b'\n').filter_map(|line| {
        if let Some(name) = line.strip_prefix(b"event:") {
            Some(Field::Name(str::from_utf8(name.trim_ascii()).ok()))
        } else {
            line.strip_prefix(b"data:").map(Field::Data)
        }
    })
}

/// Codecs read newline-separated fields. The gateway also accepts relays
/// which split one JSON token across trimmed data fields.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Lines,
    Joined,
}

pub struct Event<'a> {
    pub name: Option<&'a str>,
    pub data: Cow<'a, [u8]>,
}

pub fn event(raw: &[u8], format: Format) -> Event<'_> {
    mapped(raw, format, |_, _| {})
}

/// Report each data span and its original byte offset for surgical edits.
pub fn mapped(raw: &[u8], format: Format, mut span: impl FnMut(Range<usize>, usize)) -> Event<'_> {
    let mut name = None;
    let mut data: Cow<'_, [u8]> = Cow::Borrowed(&[]);
    for field in fields(raw) {
        match field {
            Field::Name(value) => {
                if format == Format::Joined || name.is_none() {
                    name = value;
                }
            }
            Field::Data(bytes) => {
                let value = match format {
                    Format::Joined => bytes.trim_ascii(),
                    Format::Lines => bytes.strip_prefix(b" ").unwrap_or(bytes),
                };
                if data.is_empty() {
                    data = Cow::Borrowed(value);
                } else {
                    if format == Format::Lines {
                        data.to_mut().push(b'\n');
                    }
                    data.to_mut().extend_from_slice(value);
                }
                span(
                    data.len() - value.len()..data.len(),
                    value.as_ptr() as usize - raw.as_ptr() as usize,
                );
            }
        }
    }
    Event { name, data }
}

pub(crate) fn data(record: &[u8]) -> Cow<'_, [u8]> {
    event(record, Format::Lines).data
}
