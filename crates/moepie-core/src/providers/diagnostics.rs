//! Structural errors may include the offending value in their original text.
//! Retain only indices, field names and source positions, even in Debug.

use std::fmt::Write;

use serde::Deserialize;
use serde_path_to_error::Segment;

use super::ProviderError;

impl ProviderError {
    /// Classify an error independently of its position in a file or form.
    pub fn kind(&self) -> &Self {
        match self {
            Self::Field { problem, .. } => problem,
            error => error,
        }
    }

    pub fn field(&self) -> Option<&str> {
        match self {
            Self::Field { path, .. } => Some(path),
            _ => None,
        }
    }

    pub(super) fn at(self, field: impl Into<String>) -> Self {
        let mut prefix = field.into();
        let problem = match self {
            Self::Field { path, problem } => {
                if !path.starts_with('[') {
                    prefix.push('.');
                }
                prefix.push_str(&path);
                problem
            }
            other => Box::new(other),
        };
        Self::Field {
            path: prefix,
            problem,
        }
    }
}

pub(super) fn decode<'de, T: Deserialize<'de>>(bytes: &'de [u8]) -> Result<T, ProviderError> {
    let mut json = serde_json::Deserializer::from_slice(bytes);
    let value = serde_path_to_error::deserialize(&mut json)
        .map_err(|err| location(Some(err.path()), err.inner()))?;
    json.end().map_err(|err| location(None, &err))?;
    Ok(value)
}

fn identifier(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && s.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn location(path: Option<&serde_path_to_error::Path>, err: &serde_json::Error) -> ProviderError {
    let mut out = String::new();
    let mut dynamic = false;
    for part in path.into_iter().flatten() {
        match part {
            Segment::Seq { index } => {
                let _ = write!(out, "[{index}]");
            }
            Segment::Map { key } if !dynamic && identifier(key) => {
                push(&mut out, key);
                dynamic = matches!(
                    key.as_str(),
                    "headers"
                        | "extraBody"
                        | "accounts"
                        | "billing"
                        | "routing"
                        | "history"
                        | "transport"
                        | "display"
                        | "discovery"
                );
            }
            // An enum tag is a value. A dynamic map key may also contain
            // private data. Use line and column for either and for unsafe names.
            _ => {
                dynamic = true;
                break;
            }
        }
    }
    // Serde reports absent and repeated *struct* fields at their parent.
    // These two messages name a static field from the Rust type. Never copy
    // text from a value/type/syntax error or an untrusted enum variant.
    if !dynamic && err.is_data() {
        let message = err.to_string();
        for prefix in ["missing field `", "duplicate field `"] {
            if let Some((key, _)) = message.strip_prefix(prefix).and_then(|s| s.split_once('`'))
                && identifier(key)
            {
                push(&mut out, key);
            }
        }
    }
    if out.is_empty() || dynamic || !err.is_data() {
        if !out.is_empty() {
            out.push(' ');
        }
        let _ = write!(out, "line {}, column {}", err.line(), err.column());
    }
    ProviderError::Invalid.at(out)
}

fn push(path: &mut String, key: &str) {
    if !path.is_empty() {
        path.push('.');
    }
    path.push_str(key);
}
