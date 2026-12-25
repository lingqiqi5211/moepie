//! Go's JSON decoder replaces damaged string data. Keep the original escape
//! spelling for event status hints and repair only unpaired UTF-16 escapes.
use serde_json::Value;
use std::borrow::Cow;

// Bound pattern matching, including strings recovered from escaped JSON.
// JSON is parsed whole: only the word patterns are slow on a long body.
const MAX_WORDS: usize = 32 * 1024;
pub(super) fn prefix(s: &str) -> &str {
    &s[..s.floor_char_boundary(MAX_WORDS.min(s.len()))]
}
pub(super) fn bounded(body: &[u8]) -> &[u8] {
    &body[..body.len().min(MAX_WORDS)]
}
/// What the vendor said, in the fields the known error shapes use.
pub(super) fn said(v: &Value) -> Option<&str> {
    let e = v.get("detail").unwrap_or(&v["error"]);
    [
        &v["errors"][0]["message"],
        &v["response"]["error"]["message"],
        &e["message"],
        e,
        &v["message"],
        &v["msg"],
    ]
    .into_iter()
    .filter_map(Value::as_str)
    .find(|s| !s.is_empty())
}
fn unit(bytes: &[u8]) -> Option<u16> {
    let digits = bytes.strip_prefix(br"\u")?.get(..4)?;
    if !digits.iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    u16::from_str_radix(std::str::from_utf8(digits).ok()?, 16).ok()
}
pub(super) fn parse(body: &[u8]) -> (Cow<'_, str>, Value) {
    let text = String::from_utf8_lossy(body);
    if let Ok(v) = serde_json::from_str(&text) {
        return (text, v);
    }
    let mut bytes = text.as_bytes();
    let mut fixed = String::new();
    let mut copied = 0;
    while let Some(i) = bytes.iter().position(|b| *b == b'\\') {
        bytes = &bytes[i..];
        match unit(bytes) {
            Some(0xd800..=0xdbff) if matches!(unit(&bytes[6..]), Some(0xdc00..=0xdfff)) => {
                bytes = &bytes[12..]
            }
            Some(0xd800..=0xdfff) => {
                let start = text.len() - bytes.len();
                fixed.push_str(&text[copied..start]);
                fixed.push('\u{fffd}');
                copied = start + 6;
                bytes = &bytes[6..];
            }
            _ => bytes = bytes.get(2..).unwrap_or_default(),
        }
    }
    if copied == 0 {
        return (text, Value::Null);
    }
    fixed.push_str(&text[copied..]);
    let json = serde_json::from_str(&fixed).unwrap_or_default();
    (Cow::Owned(fixed), json)
}
