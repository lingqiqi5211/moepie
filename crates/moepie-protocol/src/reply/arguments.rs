//! A Responses function call can finish with more arguments than its deltas
//! contained. Send incomplete fragments immediately. Keep just the last
//! closing delta replaceable until the provider commits the item.
#[derive(Default)]
pub(super) struct Arguments {
    text: String,
    sent: usize,
    boundary: Boundary,
    received_delta: bool,
}

/// Track a fragmented argument object without repeatedly parsing its prefix.
#[derive(Default)]
pub(super) struct Boundary {
    depth: i32,
    quoted: bool,
    escape: bool,
    began: bool,
}

impl Boundary {
    pub fn closed(&self) -> bool {
        self.began && self.depth == 0 && !self.quoted
    }

    pub fn push(&mut self, value: &str) {
        for b in value.bytes() {
            if self.escape {
                self.escape = false;
            } else if self.quoted {
                self.escape = b == b'\\';
                self.quoted = b != b'"';
            } else {
                match b {
                    b'"' => self.quoted = true,
                    b'{' | b'[' => {
                        self.depth += 1;
                        self.began = true;
                    }
                    b'}' | b']' => self.depth -= 1,
                    _ => {}
                }
            }
        }
    }
}

impl Arguments {
    pub fn delta(&mut self, value: &str) -> &str {
        if !self.received_delta && !value.is_empty() {
            // An added item may contain an initial snapshot (often `{}`).
            // Once the provider starts deltas they describe the full value.
            self.received_delta = true;
            if self.sent == 0 {
                self.text.clear();
            }
        }
        self.text.push_str(value);
        self.boundary.push(value);
        if self.boundary.closed() {
            ""
        } else {
            self.flush()
        }
    }

    pub fn snapshot(&mut self, full: &str) -> usize {
        let before = self.text.len();
        let valid = |s: &str| serde_json::from_str::<serde::de::IgnoredAny>(s).is_ok();
        if !full.is_empty()
            && full.starts_with(&self.text[..self.sent])
            && (self.text.is_empty()
                || !valid(&self.text)
                || (full.trim().len() > self.text.trim().len() && valid(full)))
        {
            self.text.truncate(self.sent);
            self.text.push_str(&full[self.sent..]);
        }
        self.text.len().saturating_sub(before)
    }

    pub fn flush(&mut self) -> &str {
        let start = self.sent;
        self.sent = self.text.len();
        &self.text[start..]
    }
}
