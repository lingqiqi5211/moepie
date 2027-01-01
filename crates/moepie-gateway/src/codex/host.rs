//! Host boundary. Login material lives for one attempt and has no Debug or
//! serialization implementation. Evidence is indexed by authenticated key ID.
use super::seals::{DigestKey, Writer};
use crate::session::Session;
use moepie_core::{
    accounts::{AccountKey, Snapshot},
    logins::Observed,
};
use std::{net::SocketAddrV4, sync::Weak};

/// A configured account's authorization for one exchange.
pub struct Signed {
    pub login: Login,
    pub codex: Option<Box<Checkout>>,
}

/// Per-seat evidence for the exact upstream model on a checked login.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Ultra {
    #[default]
    Unknown,
    Unsupported,
    Supported,
}

#[derive(Clone)]
pub struct Checkout {
    pub key: AccountKey,
    pub observed: Observed,
    pub access_only: bool,
    pub proxy: Option<String>,
    pub snapshot: Weak<Snapshot>,
    pub checked_at: tokio::time::Instant,
    pub ultra: Ultra,
    #[doc(hidden)]
    pub loopback: Option<Loopback>,
}

/// Explicit isolated test endpoint. Runtime configuration cannot supply one.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct Loopback(SocketAddrV4);
impl Loopback {
    pub fn new(addr: SocketAddrV4) -> Option<Self> {
        (addr.ip().is_loopback() && ![0, 1455, 3425, 3430].contains(&addr.port()))
            .then_some(Self(addr))
    }
    pub fn apply(self, url: &mut reqwest::Url) {
        url.set_scheme("http").expect("HTTP fixture scheme");
        url.set_ip_host((*self.0.ip()).into())
            .expect("IPv4 fixture host");
        url.set_port(Some(self.0.port())).expect("fixture port");
    }
}

pub enum Login {
    Copilot(crate::copilot::Turn),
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
        /// The selected variant shapes the payload even when the wire ID is overridden.
        variant: String,
        wire: String,
        tier: Option<String>,
        prompt_as_written: bool,
        proxy: Option<String>,
        loopback: Option<Loopback>,
    },
    Vertex {
        token: String,
    },
}

/// The generic Codex prompt carried by magpie 0.1.17 (Apache-2.0).
/// See the adjacent license and provenance note.
pub const GENERIC_PROMPT: &str = include_str!("codex_prompt.md");

/// Host settings and cached native entries for one signed-in client and query.
#[derive(Default)]
pub struct Catalog {
    pub options: super::models::Options,
    pub cached: Vec<serde_json::Value>,
    pub prompt: String,
    pub tiers: Vec<serde_json::Value>,
    pub window: u32,
}

pub enum Refresh {
    Blocked,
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
