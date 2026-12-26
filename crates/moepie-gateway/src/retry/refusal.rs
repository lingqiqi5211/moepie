//! Decode error carriers once. Keep field paths out of natural-language matches.
use super::Refusal;
use moepie_protocol::{array, string};
use serde_json::Value;

const BYTES: usize = 64 * 1024;
const DEPTH: usize = 12;
const SEGMENTS: usize = 256;
const CARRIERS: &[&str] = &[
    "error",
    "response",
    "message",
    "detail",
    "details",
    "description",
    "msg",
    "metadata",
    "raw",
    "errors",
    "err",
    "error_msg",
    "reason",
    "error_description",
];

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
}

impl Refusal<'_> {
    pub fn parse(self) -> Parsed {
        let mut parsed = Parsed {
            status: self.status,
            text: String::new(),
            issues: vec![],
            missing_model: false,
            scans: 0,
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
        if self.issues.len() >= SEGMENTS || self.text.len() >= BYTES {
            return;
        }
        let mut text = s.replace(r#"\""#, "\"");
        if !text.is_empty() && !self.text.is_empty() {
            self.text.push('\n');
        }
        text.truncate(text.floor_char_boundary((BYTES - self.text.len()).min(text.len())));
        self.text.push_str(&text);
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
            self.scans += 1;
            if self.scans > SEGMENTS {
                return;
            }
            let mut values = serde_json::Deserializer::from_str(&s[at..]).into_iter::<Value>();
            let Some(Ok(v)) = values.next() else { continue };
            cursor = at + values.byte_offset();
            if !v.is_object()
                && !array(&v)
                    .iter()
                    .any(|item| item.is_object() || item.is_array())
            {
                continue;
            }
            if start < at {
                self.push(&s[start..at], ctx);
            }
            let before = self.issues.len();
            self.visit(&v, ctx, depth + 1);
            if self.issues.len() == before && depth + 1 < DEPTH {
                self.push(&s[at..cursor], ctx);
            }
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
                let ctx = Issue {
                    param: v["param"].as_str().unwrap_or(&parent.param).to_owned(),
                    loc: if loc.is_empty() {
                        parent.loc.clone()
                    } else {
                        loc.to_vec()
                    },
                    extra: v["type"] == "extra_forbidden",
                    unsupported: v["code"] == "unsupported_parameter",
                    invalid: parent.invalid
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
                if m.contains_key("role") && m.contains_key("content") {
                    self.push("", &ctx);
                    return;
                }
                if let Some(code) = v["code"]
                    .as_str()
                    .filter(|c| c.starts_with("invalid_encrypted_"))
                {
                    self.push(code, &ctx);
                }
                for k in CARRIERS {
                    if let Some(child) = m.get(*k) {
                        self.visit(child, &ctx, depth + 1);
                    }
                }
                if self.issues.len() == before {
                    // Never feed request echoes or validation metadata back to matchers.
                    let echo = [
                        "input", "messages", "content", "role", "schema", "request", "payload",
                        "tools", "prompt",
                    ];
                    if !echo.iter().any(|k| m.contains_key(*k))
                        && !m.keys().any(|k| CARRIERS.contains(&k.as_str()))
                    {
                        for (key, val) in m {
                            if !matches!(
                                key.as_str(),
                                "type"
                                    | "code"
                                    | "status"
                                    | "model"
                                    | "param"
                                    | "loc"
                                    | "request_id"
                                    | "id"
                            ) && val.is_string()
                            {
                                self.visit(val, &ctx, depth + 1);
                            }
                        }
                    }
                    if self.issues.len() == before
                        && (echo.iter().any(|k| m.contains_key(*k))
                            || !ctx.loc.is_empty()
                            || !ctx.param.is_empty())
                    {
                        self.push("", &ctx);
                    }
                }
            }
            _ => (),
        }
    }
}
