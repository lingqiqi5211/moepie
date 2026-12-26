//! Decode error carriers once. Keep field paths out of natural-language matches.
use super::Refusal;
use moepie_protocol::{array, string};
use serde_json::Value;

const BYTES: usize = 64 * 1024;
const DEPTH: usize = 12;
const SEGMENTS: usize = 256;
// Keep and decode every provider explanation, regardless of its wrapper. Skip
// only request echoes and structural metadata. Never fall back to serializing
// an object after filtering it. A refusal without prose can still name a field.
fn excluded(key: &str) -> bool {
    matches!(
        key,
        "input"
            | "messages"
            | "contents"
            | "content"
            | "role"
            | "schema"
            | "request"
            | "payload"
            | "tools"
            | "prompt"
            | "type"
            | "code"
            | "status"
            | "provider"
            | "model"
            | "param"
            | "loc"
            | "request_id"
            | "id"
    )
}

// Some plain-text relays quote an entire inline envelope. Peel only that
// layer, leaving escapes inside its JSON strings for the JSON decoder.
fn envelope(s: &str, remaining: &mut usize) -> Option<(Value, usize)> {
    // Charge a failed parse or an escaped copy for the entire slice. For
    // successful plain JSON only the consumed prefix was visited.
    let s = &s[..s.floor_char_boundary(s.len().min(*remaining))];
    *remaining -= s.len();
    fn decode(s: &str) -> Option<(Value, usize)> {
        let mut values = serde_json::Deserializer::from_str(s).into_iter::<Value>();
        Some((values.next()?.ok()?, values.byte_offset()))
    }
    if !s[1..]
        .trim_start_matches([' ', '\t', '\r', '\n', '{', '['])
        .starts_with(r#"\""#)
    {
        let (v, n) = decode(s)?;
        *remaining += s.len() - n;
        return Some((v, n));
    }
    let mut chars = s.chars().peekable();
    let decoded: String = std::iter::from_fn(|| {
        let c = chars.next()?;
        if c == '\\' && matches!(chars.peek(), Some('"' | '\\')) {
            chars.next()
        } else {
            Some(c)
        }
    })
    .collect();
    let (v, len) = decode(&decoded)?;
    let mut end = 0;
    for c in decoded[..len].chars() {
        if s[end..].starts_with(r#"\""#) || s[end..].starts_with(r"\\") {
            end += 1;
        }
        end += c.len_utf8();
    }
    Some((v, end))
}

#[derive(Default)]
pub(super) struct Issue {
    pub text: String,
    pub param: String,
    pub loc: Vec<Value>,
    pub invalid: bool,
    pub extra: bool,
    pub unsupported: bool,
}

impl Issue {
    pub fn target(&self) -> String {
        if self.loc.is_empty() {
            self.param.to_ascii_lowercase()
        } else {
            self.loc
                .iter()
                .map(|x| x.as_str().unwrap_or("#"))
                .collect::<Vec<_>>()
                .join(".")
                .to_ascii_lowercase()
        }
    }
}

pub struct Parsed {
    pub(super) status: u16,
    pub(super) text: String,
    pub(super) issues: Vec<Issue>,
    pub(super) missing_model: bool,
    scans: usize,
    remaining: usize,
}

impl Refusal<'_> {
    pub fn parse(self) -> Parsed {
        let mut parsed = Parsed {
            status: self.status,
            text: String::new(),
            issues: vec![],
            missing_model: false,
            scans: 0,
            remaining: 4 * BYTES,
        };
        let end = self
            .message
            .floor_char_boundary(self.message.len().min(BYTES));
        parsed.scan(&self.message[..end], &Issue::default(), 0);
        parsed
    }
}

impl Parsed {
    pub fn message(&self) -> &str {
        &self.text
    }

    fn push(&mut self, s: &str, ctx: &Issue) {
        if self.text.len() >= BYTES {
            return;
        }
        let mut text = s.replace(r#"\""#, "\"").replace(r"\'", "'");
        if !text.is_empty() && !self.text.is_empty() {
            self.text.push('\n');
        }
        text.truncate(text.floor_char_boundary((BYTES - self.text.len()).min(text.len())));
        self.text.push_str(&text);
        if self.issues.len() >= SEGMENTS {
            return;
        }
        self.issues.push(Issue {
            text,
            param: ctx.param.clone(),
            loc: ctx.loc.clone(),
            invalid: ctx.invalid,
            extra: ctx.extra,
            unsupported: ctx.unsupported,
        });
    }

    // Numeric subscripts such as tools[0] are part of the refusal's spelling.
    fn scan(&mut self, s: &str, ctx: &Issue, depth: usize) {
        if depth >= DEPTH {
            self.push("", ctx);
            return;
        }
        let (mut start, mut cursor) = (0, 0);
        while let Some(offset) = s[cursor..].find(['{', '[']) {
            let at = cursor + offset;
            cursor = at + 1;
            if self.scans >= SEGMENTS || self.remaining == 0 {
                break;
            }
            self.scans += 1;
            let Some((v, len)) = envelope(&s[at..], &mut self.remaining) else {
                continue;
            };
            cursor = at + len;
            if v.as_array().is_some_and(|a| a.iter().all(Value::is_number))
                || v.as_object()
                    .is_some_and(|m| m.len() == 1 && v["code"].is_number())
            {
                continue;
            }
            if start < at {
                self.push(&s[start..at], ctx);
            }
            self.visit(&v, ctx, depth + 1);
            start = cursor;
        }
        if start < s.len() {
            self.push(&s[start..], ctx);
        }
    }

    fn visit(&mut self, v: &Value, parent: &Issue, depth: usize) {
        if depth >= DEPTH {
            self.push("", parent);
            return;
        }
        if self.issues.len() >= SEGMENTS {
            return;
        }
        match v {
            Value::String(s) => self.scan(s, parent, depth),
            Value::Array(a) => {
                for child in a.iter().take(SEGMENTS) {
                    self.visit(child, parent, depth + 1);
                }
            }
            Value::Object(m) => {
                let mut loc = array(&v["loc"]);
                if loc.first().is_some_and(|x| x == "body") {
                    loc = &loc[1..];
                }
                // A complete conversation turn is itself echoed input, even
                // when the relay omitted the surrounding messages array.
                if m.contains_key("role") && (m.contains_key("content") || m.contains_key("parts"))
                {
                    return;
                }
                let param = v["param"].as_str().filter(|s| !s.is_empty());
                let inherit = param.is_none_or(|p| p == parent.param)
                    && (loc.is_empty() || loc == parent.loc);
                let ctx = Issue {
                    param: param
                        .unwrap_or(if inherit { &parent.param } else { "" })
                        .to_owned(),
                    loc: if inherit {
                        parent.loc.clone()
                    } else {
                        loc.to_vec()
                    },
                    extra: v["type"] == "extra_forbidden" || inherit && parent.extra,
                    unsupported: v["code"] == "unsupported_parameter"
                        || inherit && parent.unsupported,
                    invalid: inherit && parent.invalid
                        || ["code", "type"].iter().any(|k| {
                            matches!(
                                string(&v[k]),
                                "unsupported_value" | "invalid_value" | "invalid_type"
                            )
                        }),
                    ..Issue::default()
                };
                self.missing_model |=
                    v["code"] == "model_not_found" || v["type"] == "model_not_found";
                let before = self.issues.len();
                if let Some(code) = v["code"]
                    .as_str()
                    .filter(|c| c.starts_with("invalid_encrypted_"))
                {
                    self.push(code, &ctx);
                }
                for (key, child) in m {
                    // A standalone {"type": ...} is also used as an inline
                    // example of the value the provider expects.
                    if !excluded(key) || key == "type" && m.len() == 1 {
                        self.visit(child, &ctx, depth + 1);
                    }
                }
                // An inner error can identify a different field. Keep the
                // outer structured rejection independently in that case.
                if (!ctx.loc.is_empty() || !ctx.param.is_empty())
                    && !self.issues[before..]
                        .iter()
                        .any(|i| i.loc == ctx.loc && i.param == ctx.param)
                {
                    self.push("", &ctx);
                }
            }
            _ => (),
        }
    }
}
