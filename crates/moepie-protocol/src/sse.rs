//! Frame complete SSE records as bytes. UTF-8 decoding belongs after framing.
use crate::reply::{Error, LIMIT};

#[derive(Default)]
pub(crate) struct Frames {
    line: Vec<u8>,
    record: Vec<u8>,
    cr: bool,
}

impl Frames {
    /// A reset may have happened between the last JSON value and its
    /// separator. Only salvage a whole nonterminal object. A truncated
    /// line or a protocol terminator must never turn the reset into success.
    pub fn recoverable(&self) -> bool {
        let record = [&self.record[..], &self.line].concat();
        serde_json::from_slice::<serde_json::Value>(&data(&record)).is_ok_and(|v| {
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
            if self.record.len() + self.line.len() + n > LIMIT {
                return Err(Error::Limit);
            }
            self.line.extend_from_slice(&bytes[..n]);
            if n == bytes.len() {
                break;
            }
            self.cr = bytes[n] == b'\r';
            bytes = &bytes[n + 1..];
            if self.line.is_empty() {
                if !self.record.is_empty() && emit(&self.record)? {
                    break;
                }
                self.record.clear();
            } else {
                self.record.append(&mut self.line);
                self.record.push(b'\n');
            }
        }
        Ok(())
    }
}

pub(crate) fn check_error(record: &[u8], data: &[u8]) -> Result<(), Error> {
    if record.split(|b| *b == b'\n').any(|line| {
        line.strip_prefix(b"event:")
            .is_some_and(|v| v.trim_ascii() == b"error")
    }) {
        let error = serde_json::from_slice(data).unwrap_or_else(|_| {
            serde_json::Value::String(String::from_utf8_lossy(data).into_owned())
        });
        crate::reply::check_failure(&error)?;
        return Err(Error::Failed(Box::new(error)));
    }
    Ok(())
}

pub(crate) fn data(record: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for line in record.split(|b| *b == b'\n') {
        if let Some(value) = line.strip_prefix(b"data:") {
            if !out.is_empty() {
                out.push(b'\n');
            }
            out.extend_from_slice(value.strip_prefix(b" ").unwrap_or(value));
        }
    }
    out
}
