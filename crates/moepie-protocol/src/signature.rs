//! Wire format shared by generateContent and clients that only return an ID.
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD as URL},
};
use sha2::{Digest, Sha256};
use std::collections::HashMap;

use crate::{chat::span, messages::Fields, wire};

pub const SKIP: &str = "skip_thought_signature_validator";

pub fn key(signature: &str) -> String {
    URL.encode(&Sha256::digest(signature.as_bytes())[..12])
}

/// The caller supplies a nonempty ID (including a fallback for unnamed calls).
pub fn signed_id(id: &str, signature: &str, kept: bool) -> String {
    if signature.is_empty() {
        return id.into();
    }
    let (mark, data) = if kept {
        ("k", key(signature))
    } else if let Ok(bytes) = STANDARD.decode(signature)
        && STANDARD.encode(&bytes) == signature
    {
        ("", URL.encode(bytes))
    } else {
        ("r", URL.encode(signature))
    };
    format!("{id}__ts{mark}{}__{data}", data.len())
}

#[derive(PartialEq, Debug)]
pub enum Signature<'a> {
    Inline(String),
    Key(&'a str),
}

/// The first complete marker decides. A length mismatch means the client
/// shortened the ID, even if the remaining bytes happen to decode.
pub fn split(id: &str) -> Option<(&str, Signature<'_>)> {
    for (i, _) in id.match_indices("__ts").filter(|(i, _)| *i != 0) {
        let suffix = &id[i + 4..];
        let (kind, rest) = match suffix.as_bytes().first() {
            Some(b'r' | b'k') => (&suffix[..1], &suffix[1..]),
            _ => ("", suffix),
        };
        let n = rest.bytes().take_while(u8::is_ascii_digit).count();
        let Some(data) = rest[n..].strip_prefix("__") else {
            continue;
        };
        if n == 0 && kind == "k" {
            continue;
        }
        if data.is_empty() || (n != 0 && rest[..n] != data.len().to_string()) {
            return None;
        }
        let bytes = URL.decode(data).ok()?;
        let sig = match kind {
            "k" if bytes.len() == 12 => Signature::Key(data),
            "k" => return None,
            "r" => Signature::Inline(String::from_utf8(bytes).ok()?),
            _ => Signature::Inline(STANDARD.encode(bytes)),
        };
        return Some((&id[..i], sig));
    }
    None
}

pub fn unsigned_id(id: &str, load: impl FnOnce(&str) -> Option<String>) -> Option<(&str, String)> {
    let (own, sig) = split(id)?;
    let sig = match sig {
        Signature::Inline(s) => s,
        Signature::Key(k) => load(k).filter(|s| !s.is_empty() && key(s) == k)?,
    };
    Some((own, sig))
}

/// Native Chat bypasses the IR. Change only the two ID fields, even if the
/// same string also occurs in user text, a schema or an argument. Cache both
/// hits and misses so a file disappearing mid-turn cannot split an exchange.
pub fn strip_chat(body: Vec<u8>, mut load: impl FnMut(&str) -> Option<String>) -> Vec<u8> {
    if memchr::memmem::find(&body, b"__ts").is_none()
        && memchr::memmem::find(&body, b"\\u00").is_none()
    {
        return body;
    }
    let Some(messages) = serde_json::from_slice::<Fields>(&body)
        .ok()
        .and_then(|root| {
            serde_json::from_str::<Vec<&serde_json::value::RawValue>>(root.get("messages")?.get())
                .ok()
        })
    else {
        return body;
    };
    let mut edits = Vec::new();
    let mut ids = HashMap::new();
    let mut strip = |fields: &Fields<'_>, key: &str| {
        let Some(raw) = fields.get(key) else { return };
        let Ok(id) = serde_json::from_str::<String>(raw.get()) else {
            return;
        };
        if let Some(value) = ids.entry(id).or_insert_with_key(|s| {
            let (own, _) = unsigned_id(s, &mut load)?;
            serde_json::to_vec(own).ok()
        }) {
            edits.push((span(&body, raw), value.clone()));
        }
    };
    for message in messages {
        let Ok(m) = serde_json::from_str::<Fields>(message.get()) else {
            continue;
        };
        strip(&m, "tool_call_id");
        if let Some(calls) = m.get("tool_calls")
            && let Ok(calls) =
                serde_json::from_str::<Vec<&serde_json::value::RawValue>>(calls.get())
        {
            for call in calls {
                if let Ok(c) = serde_json::from_str::<Fields>(call.get()) {
                    strip(&c, "id");
                }
            }
        }
    }
    if edits.is_empty() {
        body
    } else {
        wire::apply(&body, edits)
    }
}
