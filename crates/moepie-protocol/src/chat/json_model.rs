//! Locate the first top-level JSON model while forwarding the original bytes.
//! Keys can straddle chunks. Only `model` (at most five unicode escapes plus
//! quotes) needs decoding. Skip over message strings and stop at the model.

#[derive(Default, Clone, Copy, PartialEq)]
enum State {
    #[default]
    Start,
    Key,
    ReadingKey,
    Colon,
    Model,
    Replacing,
    Other,
    InString,
    Done,
}

#[derive(Default)]
pub(super) struct JsonModel {
    state: State,
    depth: usize,
    escaped: bool,
    key: [u8; 32],
    len: usize,
}

impl JsonModel {
    pub(super) fn push(&mut self, bytes: &[u8], model: &[u8]) -> Vec<u8> {
        use State::*;
        let mut out = Vec::with_capacity(bytes.len());
        let mut start = 0;
        let mut i = 0;
        while i < bytes.len() && self.state != Done {
            if matches!(self.state, InString | Replacing) && !self.escaped {
                let Some(n) = memchr::memchr2(b'"', b'\\', &bytes[i..]) else {
                    break;
                };
                i += n;
            }
            let c = bytes[i];
            i += 1;
            if matches!(self.state, InString | Replacing | ReadingKey) {
                if self.state == ReadingKey {
                    if self.len == self.key.len() {
                        self.state = InString;
                    } else {
                        self.key[self.len] = c;
                        self.len += 1;
                    }
                }
                if self.escaped {
                    self.escaped = false;
                } else if c == b'\\' {
                    self.escaped = true;
                } else if c == b'"' {
                    self.state = match self.state {
                        Replacing => {
                            start = i;
                            Done
                        }
                        ReadingKey if self.model_key() => Colon,
                        _ => Other,
                    };
                }
                continue;
            }
            if c.is_ascii_whitespace() {
                continue;
            }
            self.state = match (self.state, c) {
                (Start, b'{') => {
                    self.depth = 1;
                    Key
                }
                (Key, b'"') => {
                    self.key[0] = c;
                    self.len = 1;
                    ReadingKey
                }
                (Colon, b':') => Model,
                (Model, b'"') => {
                    out.extend_from_slice(&bytes[start..i - 1]);
                    out.extend_from_slice(model);
                    Replacing
                }
                (Other, b'"') => InString,
                (Other, b'{' | b'[') => {
                    self.depth += 1;
                    Other
                }
                (Other, b'}' | b']') if self.depth > 1 => {
                    self.depth -= 1;
                    Other
                }
                (Other, b'}') => Done,
                (Other, b',') if self.depth == 1 => Key,
                (Other, _) => Other,
                // An empty object, a non-string model or a different envelope.
                _ => Done,
            };
        }
        if self.state != Replacing {
            out.extend_from_slice(&bytes[start..]);
        }
        out
    }

    fn model_key(&self) -> bool {
        let key = &self.key[..self.len];
        key == br#""model""#
            || (key.contains(&b'\\')
                && serde_json::from_slice::<String>(key).is_ok_and(|s| s == "model"))
    }
}
