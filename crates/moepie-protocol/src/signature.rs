//! Wire format shared by generateContent and clients that only return an ID.
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD as URL},
};
use sha2::{Digest, Sha256};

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
