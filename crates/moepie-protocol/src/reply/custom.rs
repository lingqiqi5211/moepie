//! A free-form tool is offered to the other protocol as a function taking one
//! string. Decode just that string as arguments arrive. Offsets refer to the
//! raw arguments that the encoder already retains for the final item.
use serde_json::Value;

pub(super) fn input(raw: &str) -> String {
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::String(s)) => s,
        Ok(v) => v["input"].as_str().unwrap_or(raw).into(),
        Err(_) => raw.into(),
    }
}

#[derive(Default)]
pub(super) struct Custom {
    at: usize,
    depth: i32,
    key: bool,
    quoted: Option<usize>,
    escape: bool,
    found: bool,
    start: Option<usize>,
    done: bool,
}

impl Custom {
    pub fn delta(&mut self, raw: &str) -> String {
        if self.done {
            return String::new();
        }
        let bytes = raw.as_bytes();
        while self.at < bytes.len() && self.start.is_none() {
            let i = self.at;
            self.at += 1;
            let c = bytes[i];
            if let Some(begin) = self.quoted {
                if self.escape {
                    self.escape = false;
                } else if c == b'\\' {
                    self.escape = true;
                } else if c == b'"' {
                    if self.key {
                        self.found = serde_json::from_str::<String>(&raw[begin..=i])
                            .is_ok_and(|key| key == "input");
                        self.key = false;
                    }
                    self.quoted = None;
                }
                continue;
            }
            match c {
                b'"' if self.depth == 0 || (self.depth == 1 && self.found) => {
                    self.start = Some(self.at)
                }
                b'"' => self.quoted = Some(i),
                b'{' | b'[' => {
                    self.depth += 1;
                    self.key = self.depth == 1;
                    self.found = false;
                }
                b'}' | b']' => self.depth -= 1,
                b',' if self.depth == 1 => {
                    self.key = true;
                    self.found = false;
                }
                b':' | b' ' | b'\t' | b'\n' | b'\r' => {}
                _ => self.found = false,
            }
        }
        let Some(start) = self.start else {
            return String::new();
        };
        // A cut may bisect a JSON escape, including a surrogate pair. All
        // other bytes are already valid UTF-8 from the outer event decoder.
        while self.at < bytes.len() {
            let i = self.at;
            match bytes[i] {
                b'"' => {
                    self.done = true;
                    break;
                }
                b'\\' => {
                    let Some(&esc) = bytes.get(i + 1) else {
                        break;
                    };
                    let size = if esc != b'u' {
                        2
                    } else if bytes
                        .get(i + 2)
                        .is_some_and(|b| b.eq_ignore_ascii_case(&b'd'))
                        && matches!(
                            bytes.get(i + 3),
                            Some(b'8' | b'9' | b'a' | b'A' | b'b' | b'B')
                        )
                    {
                        12
                    } else {
                        6
                    };
                    if bytes.len() - i < size {
                        break;
                    }
                    self.at += size;
                }
                _ => self.at += 1,
            }
        }
        self.start = Some(self.at);
        let Some(encoded) = raw.get(start..self.at).filter(|s| !s.is_empty()) else {
            return String::new();
        };
        serde_json::from_str(&format!("\"{encoded}\"")).unwrap_or_default()
    }
}
