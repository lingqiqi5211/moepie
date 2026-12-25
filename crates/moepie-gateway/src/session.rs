//! Request-local identity. Only the digests may enter routing state.
use axum::http::HeaderMap;
use moepie_protocol::ir::Request;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Turn {
    pub number: usize,
    pub within: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SessionKey {
    pub(crate) scope: [u8; 32],
    pub(crate) conversation: [u8; 32],
    pub(crate) lead: Option<[u8; 32]>,
}

pub struct Session {
    pub turn: Turn,
    pub kind: String,
    pub parent: Option<String>,
    pub agent: Option<String>,
    pub turn_id: String,
}

impl Session {
    /// Use original headers and body for identity, restored input for turns.
    pub fn identify(_headers: &HeaderMap, _body: &[u8], _request: &Request) -> Self {
        unimplemented!()
    }

    /// Supply an opaque gateway key ID (empty for local callers), never a secret.
    pub fn key(&self, _key_id: &str, _scope: &str) -> SessionKey {
        unimplemented!()
    }

    pub fn rule_key(&self, _key_id: &str, _group: &str) -> SessionKey {
        unimplemented!()
    }
}
