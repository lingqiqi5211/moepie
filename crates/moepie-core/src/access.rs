//! Gateway key authentication and routing policy. The gateway owns peer checks.

use std::path::PathBuf;

use jiff::Timestamp;

use crate::{budget::Limits, routes::groups};

#[derive(Clone, Debug)]
pub struct Issuer {
    pub key_id: String,
    pub key_name: String,
    pub limits: Limits,
}

#[derive(Clone)]
pub struct Identity {
    pub key_id: String,
    pub key_name: String,
    pub issuer: Option<Issuer>,
    pub limits: Limits,
    pub models: Vec<String>,
    pub accounts: Vec<String>,
    pub expires: Option<Timestamp>,
    pub issues: bool,
    pub quotas: bool,
    pub browser: bool,
    pub default: bool,
    digest: [u8; 32],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Denied {
    Unknown,
    Refused(String),
    Unreadable,
}

#[derive(Clone)]
pub struct KeyStore {
    path: PathBuf,
}

impl KeyStore {
    /// The path names the new gateway key file, not the legacy caller file.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn check(&self, _secret: &str, _now: Timestamp) -> Result<Identity, Denied> {
        let _ = &self.path;
        Err(Denied::Unreadable)
    }

    /// For a connection already authenticated by `check`.
    pub fn still_valid(&self, who: &Identity, _now: Timestamp) -> bool {
        let _ = who.digest;
        false
    }
}

impl Identity {
    /// Check model and group scope. Check each expanded credential separately.
    pub fn allows_member(&self, _groups: &groups::Snapshot, _m: &groups::Member) -> bool {
        false
    }

    pub fn allows_account(&self, _provider: &str, _account: &str) -> bool {
        false
    }
}
