//! Host boundary. Login material lives for one attempt and has no Debug or
//! serialization implementation. Evidence is indexed by authenticated key ID.
use super::seals::{DigestKey, Writer};
use crate::session::Session;

pub enum Login {
    ChatGpt {
        id: String,
        token: String,
        account: String,
        version: String,
        platform: String,
        prompt: String,
    },
    OpenAi {
        id: String,
        token: String,
    },
    Google {
        id: String,
        token: String,
        project: String,
        user_agent: String,
        unified: bool,
        wire: String,
        tier: Option<String>,
        prompt_as_written: bool,
    },
    Vertex {
        token: String,
    },
}

pub enum Refresh {
    Revoked,
    Unavailable,
    Timeout,
}

/// Synchronous methods consult the host's in-memory index and enqueue writes.
/// Do not perform blocking disk I/O or fall back to another caller's data.
pub trait Evidence: Send + Sync {
    fn answers(&self, scope: &str, session: &Session) -> Vec<String>;
    fn writer(&self, scope: &str, checkpoint: DigestKey) -> Option<Writer>;
    fn wrote(&self, scope: &str, checkpoint: DigestKey, writer: Writer);
}
