//! The Chat, Responses, Messages and Gemini protocols, the representation they
//! are translated through, and the per-vendor quirks. This crate does no IO.

pub mod chat;
pub mod continuation;
pub mod gemini;
pub mod interactions;
pub mod ir;
mod messages;
pub mod quirks;
pub mod reply;
pub mod request;
pub mod signature;
pub mod sse;
pub mod textcalls;
pub mod vendor;
mod wire;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    Chat,
    Responses,
    #[serde(rename = "anthropic")]
    Messages,
    Gemini,
}

/// The last path component identifies the family on a multi-model relay.
pub fn claude_model(model: &str) -> bool {
    let name = model
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    name.starts_with("claude")
        || name.starts_with("anthropic.claude")
        || name.contains(".anthropic.claude")
}

/// Messages generation settings accept additional vendor prefixes. Endpoint
/// selection intentionally uses the narrower last-component rule above.
fn anthropic_model(model: &str) -> bool {
    let name = model.to_ascii_lowercase();
    name.match_indices("claude-")
        .any(|(at, _)| at == 0 || matches!(name.as_bytes()[at - 1], b'/' | b'.' | b':' | b'-'))
}

pub fn string(v: &serde_json::Value) -> &str {
    v.as_str().unwrap_or_default()
}

pub fn array(v: &serde_json::Value) -> &[serde_json::Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}
