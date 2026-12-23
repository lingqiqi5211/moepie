//! The Chat, Responses, Messages and Gemini protocols, the representation they
//! are translated through, and the per-vendor quirks. This crate does no IO.

pub mod chat;
pub mod ir;
pub mod reply;
pub mod request;
mod sse;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Protocol {
    Chat,
    Responses,
}

fn string(v: &serde_json::Value) -> &str {
    v.as_str().unwrap_or_default()
}

fn array(v: &serde_json::Value) -> &[serde_json::Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}
