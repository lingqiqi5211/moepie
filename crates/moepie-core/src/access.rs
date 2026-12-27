//! Gateway keys. All file operations block and belong on a blocking worker.
//! Authenticate each turn from disk. A cached identity only identifies the
//! connection, never the policy for its next request.

mod identity;
mod issue;
pub mod oidc;
mod scope;
mod store;

pub use identity::KeyHints;
use std::{
    fmt,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::budget::{Limit, Limits};
pub use issue::{Issue, MAX_TTL, MIN_TTL};
pub use scope::{AccountRef, Accounts, held};

pub const FILE_NAME: &str = "gateway-keys.json";
pub const PREFIX: &str = "sk-magpie-key-";
const MANAGED: &str = "sk-magpie-";

#[derive(Clone)]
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
    /// Both lists named this provider but had no account in common.
    pub blocked_providers: Vec<String>,
    pub expires: Option<Timestamp>,
    pub issues: bool,
    pub quotas: bool,
    pub browser: bool,
    pub read_only: bool,
    pub default: bool,
    digest: ring::hmac::Tag,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Denied {
    Unknown,
    Refused(String),
    Unreadable,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("gateway key file unavailable")]
    Io,
    #[error("gateway key file does not exist")]
    Missing,
    #[error("gateway key file already exists")]
    Exists,
    #[error("gateway key file backup failed")]
    Backup,
    #[error("gateway key file changed")]
    Conflict,
    #[error("newer gateway key file version")]
    NewerVersion,
    #[error("gateway key not found")]
    NotFound,
    #[error("invalid gateway key {0}")]
    Invalid(&'static str),
    #[error("gateway key cannot issue that grant")]
    Forbidden,
}

/// Persistent records use stable key IDs. Permanent keys remain until removed.
/// Issuance has no count cap. Issue and explicit prune remove orphaned keys
/// and keys expired for an hour. There is no resident authentication cache.
#[derive(Clone)]
pub struct KeyStore {
    path: Option<PathBuf>,
    edits: Arc<AtomicU64>,
}

/// Metadata returned by list and issue. Never contains a credential.
#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Key {
    pub id: String,
    pub name: String,
    pub off: bool,
    pub lan: bool,
    pub browser: bool,
    #[serde(
        default,
        rename = "readOnly",
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub read_only: bool,
    pub issues: bool,
    pub quotas: bool,
    pub issuer: String,
    #[serde(with = "store::expiry")]
    pub expires: Option<Timestamp>,
    pub models: Vec<String>,
    pub accounts: Vec<String>,
    #[serde(deserialize_with = "store::limits")]
    pub limits: Limits,
    #[serde(skip)]
    pub masked: String,
}

pub struct Listing {
    pub revision: String,
    pub keys: Vec<Key>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Record {
    pub(crate) key: Key,
    pub(crate) secret: String,
}

/// The explicit administrator copy path. Do not serialize this as a list item.
pub struct Credential {
    pub key: Key,
    secret: String,
}
impl Credential {
    pub fn secret(&self) -> &str {
        &self.secret
    }
}

// User-supplied names can themselves contain sensitive data.
macro_rules! opaque_debug {
    ($($t:ty),*) => {$(
        impl fmt::Debug for $t {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.debug_struct(stringify!($t)).finish_non_exhaustive()
            }
        }
    )*};
}
opaque_debug!(Identity, Issuer, Credential, Key, Listing);

pub enum NewKey<'a> {
    Generated,
    Custom(&'a str),
    Browser,
    Sharing,
}

pub enum Edit {
    Rename(String),
    Enabled(bool),
    Move(usize),
    Remove,
    BrowserOnly,
    Issues(bool),
    Quotas(bool),
    Models(Vec<String>),
    Accounts(Accounts),
    /// None replaces the entire list. Some(index) edits that slot.
    Limit(Option<usize>, Limit),
    Reset(Option<usize>),
}

fn name(value: &str) -> Result<String, Error> {
    let value = value.trim();
    if value.is_empty() || value.chars().count() > 120 {
        return Err(Error::Invalid("name"));
    }
    Ok(value.into())
}

fn random<const N: usize>() -> Result<String, Error> {
    use fmt::Write;
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|_| Error::Io)?;
    let mut s = String::with_capacity(N * 2);
    for b in bytes {
        write!(s, "{b:02x}").expect("writing to a string");
    }
    Ok(s)
}

fn generated() -> Result<String, Error> {
    Ok(format!("{PREFIX}{}", random::<24>()?))
}

impl Record {
    fn new(label: &str, kind: NewKey<'_>) -> Result<Self, Error> {
        let secret = match kind {
            NewKey::Custom(raw) => {
                let s = raw.trim();
                if !(8..=256).contains(&s.len())
                    || !s.bytes().all(|b| b.is_ascii_graphic())
                    || s.starts_with(MANAGED)
                {
                    return Err(Error::Invalid("value"));
                }
                s.to_owned()
            }
            _ => generated()?,
        };
        Ok(Self {
            secret,
            key: Key {
                id: random::<12>()?,
                name: name(label)?,
                off: false,
                lan: matches!(kind, NewKey::Sharing),
                browser: matches!(kind, NewKey::Browser),
                read_only: false,
                issues: false,
                quotas: false,
                issuer: String::new(),
                expires: None,
                models: vec![],
                accounts: vec![],
                limits: Limits::new([]).map_err(|_| Error::Invalid("limits"))?,
                masked: String::new(),
            },
        })
    }

    fn listed(&self) -> Key {
        let mut key = self.key.clone();
        let s = &self.secret;
        let (prefix, shown) = if s.starts_with(PREFIX) {
            (PREFIX, 6)
        } else if s.starts_with(MANAGED) {
            (MANAGED, 6)
        } else {
            ("", 4)
        };
        // Never show more than half of what follows the public prefix.
        let private = &s[prefix.len()..];
        key.masked = if private.len() >= 12 {
            format!("{prefix}…{}", &private[private.len() - shown..])
        } else {
            "…".into()
        };
        key
    }

    fn credential(&self) -> Credential {
        Credential {
            key: self.listed(),
            secret: self.secret.clone(),
        }
    }
}

impl KeyStore {
    /// The path names the new gateway key file, not the legacy caller file.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: Some(path.into()),
            edits: Arc::default(),
        }
    }

    /// A host with an explicit provider catalog but no data directory. Treat
    /// every lookup as a missing file, without consulting the working directory.
    pub fn unconfigured() -> Self {
        Self {
            path: None,
            edits: Arc::default(),
        }
    }

    pub fn add(&self, label: &str, kind: NewKey<'_>) -> Result<Credential, Error> {
        let record = Record::new(label, kind)?;
        self.insert(|records| {
            if identity::find(records, &record.secret).is_some() {
                return Err(Error::Invalid("duplicate"));
            }
            let result = record.credential();
            records.push(record);
            Ok(result)
        })
    }

    pub fn copy(&self, id: &str) -> Result<Credential, Error> {
        self.read()?
            .iter()
            .find(|r| r.key.id == id)
            .map(Record::credential)
            .ok_or(Error::NotFound)
    }

    pub fn rotate(&self, id: &str, revision: &str) -> Result<Credential, Error> {
        self.change(Some(revision), |records| {
            let r = records
                .iter_mut()
                .find(|r| r.key.id == id)
                .ok_or(Error::NotFound)?;
            r.secret = generated()?;
            Ok(r.credential())
        })
    }

    pub fn edit(&self, id: &str, revision: &str, edit: Edit, now: Timestamp) -> Result<(), Error> {
        self.change(Some(revision), |records| {
            let i = records
                .iter()
                .position(|r| r.key.id == id)
                .ok_or(Error::NotFound)?;
            let k = &mut records[i].key;
            match edit {
                Edit::Rename(label) => k.name = name(&label)?,
                Edit::Enabled(on) => k.off = !on,
                Edit::Move(n) => {
                    if n >= records.len() {
                        return Err(Error::Invalid("position"));
                    }
                    let r = records.remove(i);
                    records.insert(n, r);
                }
                Edit::Remove => {
                    records.remove(i);
                }
                Edit::BrowserOnly => {
                    if k.lan {
                        return Err(Error::Forbidden);
                    }
                    k.browser = true;
                    k.issues = false;
                }
                Edit::Issues(on) => {
                    if on
                        && (k.browser || k.read_only || !k.issuer.is_empty() || k.expires.is_some())
                    {
                        return Err(Error::Forbidden);
                    }
                    k.issues = on;
                }
                Edit::Quotas(on) => k.quotas = on,
                Edit::Models(m) => k.models = scope::clean(&m)?,
                Edit::Accounts(a) => k.accounts = a.0,
                Edit::Limit(index, value) => {
                    let invalid = |_| Error::Invalid("limit");
                    if index.is_none() {
                        k.limits =
                            Limits::new(k.limits.as_slice().first().copied()).map_err(invalid)?;
                        if value.tokens == 0 && value.cost == 0.0 && k.limits.as_slice().is_empty()
                        {
                            return Ok(());
                        }
                    }
                    k.limits
                        .set(index.unwrap_or(0), value, now)
                        .map_err(invalid)?;
                }
                Edit::Reset(index) => k
                    .limits
                    .reset(index, now)
                    .map_err(|_| Error::Invalid("reset"))?,
            }
            Ok(())
        })
    }
}
