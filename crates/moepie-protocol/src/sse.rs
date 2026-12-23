//! Frame complete SSE records as bytes. UTF-8 decoding belongs after framing.
use crate::reply::{Error, LIMIT};

#[derive(Default)]
pub(crate) struct Frames {
    line: Vec<u8>,
    record: Vec<u8>,
    cr: bool,
}

impl Frames {
    pub fn push(
        &mut self,
        mut bytes: &[u8],
        mut emit: impl FnMut(&[u8]) -> Result<bool, Error>,
    ) -> Result<(), Error> {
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
