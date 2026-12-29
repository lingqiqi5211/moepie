//! Subscription account contracts. See `docs/subsystems/accounts-coverage.md`.
#[doc(hidden)]
pub mod antigravity;
#[doc(hidden)]
pub mod claude;
pub mod codex;
pub mod copilot;
mod disk;
pub mod gemini;
pub mod google_project;
pub mod import;
mod library;
mod preferences;
mod records;
pub(crate) use records::PluginLapse;

use crate::{clock::Timestamp, providers::ProviderSet};
pub use library::{Library, StoredSource};
use serde_json::value::RawValue;
use std::{collections::HashMap, path::Path, sync::Arc};
use tokio::sync::watch;

/// Check public policy before opening any account storage. An unreadable
/// setting must never be interpreted as permission to discover credentials.
pub fn discovery_disabled(root: &Path) -> Result<bool, Error> {
    if std::env::var_os("MAGPIE_NO_ACCOUNTS").is_some_and(|v| {
        !matches!(
            v.to_string_lossy().trim().to_ascii_lowercase().as_str(),
            "" | "0" | "false"
        )
    }) {
        return Ok(true);
    }
    crate::migrate::account_discovery_off(root).map_err(|e| match e {
        crate::migrate::Error::Config(_) => Error::InvalidData,
        _ => Error::Read,
    })
}

/// Apply provider preferences to a verified keyless pool without opening
/// account files when discovery is disabled.
pub(crate) fn public_plugin_accounts(
    provider: &crate::providers::ProviderSettings,
    logins: &[Login],
    now: Timestamp,
) -> Result<Vec<Account>, Error> {
    preferences::apply(provider, logins, now)
}

/// Stable across renames, plan changes, reordering and credential rotation.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct AccountKey {
    pub provider: String,
    pub id: String,
}

impl AccountKey {
    /// The public account selector. Internal routing keys have a different spelling.
    pub fn pin(&self) -> String {
        format!("{}/{}", self.provider, self.id)
    }
}

/// Safe facts supplied by a sign-in source. No paths, tokens or vendor errors.
#[derive(Clone, PartialEq)]
pub struct Login {
    pub key: AccountKey,
    /// Storage namespace, which can differ from the public provider ID.
    pub agent: String,
    pub user: String,
    pub plan: String,
    pub seen: Option<Timestamp>,
    /// The agent is currently signed in here, independently of gateway use.
    pub active: bool,
    /// The adapter's stand-in when the local agent is signed out.
    pub first: bool,
    pub on: bool,
    pub paused: bool,
    pub off_until: Option<Timestamp>,
    pub own: bool,
    /// Supplied by the adapter. Setup tokens, access-only and other homes cannot switch.
    pub switchable: bool,
    pub returns: bool,
    pub lapsed: Option<Lapse>,
    /// Hard expiry only. A renewable token's deadline stays private.
    pub expires: Option<Timestamp>,
    /// Observed upstream model IDs. None means no observation.
    pub listed: Option<Vec<String>>,
}

/// An adapter's fixed, safe explanation. Never forward a vendor response.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Lapse(&'static str);

impl Lapse {
    pub fn new(reason: &'static str) -> Result<Self, Error> {
        if reason.trim().is_empty() || reason.len() > 120 || reason.contains(char::is_control) {
            return Err(Error::InvalidData);
        }
        Ok(Self(reason))
    }

    pub fn reason(self) -> &'static str {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mode {
    Proxy,
    Acp,
    Switch,
}

#[derive(Clone, Default)]
pub struct Caps {
    /// Zero removes the account cap. Otherwise 1 through 99.
    pub percent: u8,
    /// Normalized window names. Absent inherits, 100 lifts the cap here.
    pub windows: HashMap<String, u8>,
}

/// A login with the user's settings from the pinned provider generation.
#[derive(Clone)]
pub struct Account {
    pub login: Login,
    pub label: String,
    pub weight: i32,
    /// User allowlist, independent of `Login::listed`. None inherits.
    pub models: Option<Vec<String>>,
    pub caps: Caps,
    pub mode: Mode,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Discovery {
    Enabled,
    Disabled,
    /// A damaged primary was read from a known good generation.
    Recovered,
    /// No usable primary, backup or earlier account generation.
    Unavailable,
    /// Reusing previously published public facts while the file is unreadable.
    Stale,
    /// The public discovery switch cannot be determined. Do not access logins.
    SettingsUnavailable,
}

pub struct Snapshot {
    pub discovery: Discovery,
    /// Ordered rows including disabled accounts. Empty pools still use subscriptions.
    pub accounts: HashMap<String, Vec<Account>>,
    /// Registered providers with no trustworthy projection. Excludes signed-out pools.
    pub unavailable: Arc<std::collections::HashSet<String>>,
    pub next_change: Option<Timestamp>,
    /// Opaque credential identity for the Codex signer and usage cache.
    #[doc(hidden)]
    pub codex_credentials: Arc<HashMap<AccountKey, codex::Observation>>,
    /// Only a matching Claude seat may consume a live usage reading.
    #[doc(hidden)]
    pub claude_owners: Arc<claude::Owners>,
}

/// Set one field. Clear a name with an empty string, a weight with 0 or 1,
/// a cap with 0, and a model restriction with an empty list.
pub enum Setting {
    On,
    Off,
    OffUntil(Timestamp),
    Name(String),
    Weight(i32),
    Cap(u8),
    WindowCap { window: String, percent: u8 },
    Models(Vec<String>),
    Mode(Option<Mode>),
}

pub enum Edit {
    Set {
        key: AccountKey,
        setting: Setting,
    },
    /// A complete permutation of this provider's stable IDs.
    Order {
        provider: String,
        ids: Vec<String>,
    },
}

/// Fixed diagnostics only. Discard parser details, file contents and host output.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum Error {
    #[error("account discovery disabled")]
    DiscoveryOff,
    #[error("account data could not be read")]
    Read,
    #[error("invalid account data")]
    InvalidData,
    #[error("account data could not be locked")]
    Lock,
    #[error("account data could not be saved privately")]
    Write,
    #[error("account not found")]
    NotFound,
    #[error("account changed, read it again")]
    Conflict,
    #[error("invalid account setting")]
    InvalidSetting,
    #[error("account operation unavailable")]
    Unavailable,
}

/// Shared by planning, account lists and settings editors. Subscribe before
/// the first snapshot. Only reload and edits may block on storage.
pub trait Store: Send + Sync {
    fn snapshot(
        &self,
        providers: &Arc<ProviderSet>,
        now: Timestamp,
    ) -> Result<Arc<Snapshot>, Error>;
    /// Reconcile external changes. On failure report the error and retain the last good data.
    fn reload(&self, now: Timestamp) -> Result<(), Error>;
    /// Re-read under the owning file's lock and change only the requested field.
    fn edit(&self, edit: Edit, now: Timestamp) -> Result<(), Error>;
    /// Coalescing invalidations after publication. No credential or account payload.
    fn subscribe(&self) -> watch::Receiver<()>;
}

/// One trusted adapter per (provider, agent). Project only this agent's saved
/// records and already cached local facts. No IO, refresh or quota callbacks.
/// The host keeps the concrete adapter for typed credential use after admission.
pub trait Source: Send + Sync {
    fn provider(&self) -> &str;
    fn agent(&self) -> &str;
    fn logins(&self, saved: &[SavedLogin], now: Timestamp) -> Result<Vec<Login>, Error>;
    #[doc(hidden)]
    fn codex_credentials(&self, _saved: &[SavedLogin]) -> HashMap<AccountKey, codex::Observation> {
        HashMap::new()
    }
}

/// Private side of the adapter boundary. The complete legacy record is also
/// the precondition for a replacement. Never Debug, serialize or forward it.
pub struct SavedLogin {
    pub login: Login,
    pub record: Box<RawValue>,
    pub hidden: bool,
    // Only a gateway checkout carries proof of the published file it came from.
    generation: Option<library::Generation>,
}

fn normalized(value: &str) -> String {
    value.trim().to_lowercase()
}

impl Login {
    fn wake(&mut self, now: Timestamp) {
        if self.off_until.is_some_and(|at| at <= now) {
            if !self.paused {
                self.on = true;
            }
            self.paused = false;
            self.off_until = None;
        }
        self.on |= self.active || self.first;
    }
    /// Account state before applying the channel's routing policy.
    pub fn enabled(&self) -> bool {
        self.on && !self.paused && self.lapsed.is_none()
    }
}

impl Account {
    pub fn enabled(&self) -> bool {
        self.login.enabled() && self.mode != Mode::Switch
    }
}

/// As in 0.1.x, unknown allowance is not proof that the current login is spent.
/// Call on the shared snapshot, outside all store locks. Some(true) means room.
pub fn in_use(rows: &[Account], room: impl Fn(&AccountKey) -> Option<bool>) -> Option<&Account> {
    let leader = rows
        .iter()
        .find(|a| (a.login.active || a.login.first) && !a.login.paused);
    if let Some(current) = leader {
        if room(&current.login.key) == Some(false)
            && let Some(next) = rows.iter().find(|a| {
                a.login.on
                    && !a.login.paused
                    && a.login.lapsed.is_none()
                    && a.login.key != current.login.key
                    && room(&a.login.key) == Some(true)
            })
        {
            return Some(next);
        }
        return Some(current);
    }
    rows.iter().find(|a| a.login.on && !a.login.paused)
}

/// Replace these fields together, even when also rotating credentials.
#[derive(Clone, Copy)]
pub struct LoginState {
    pub on: bool,
    pub paused: bool,
    pub off_until: Option<Timestamp>,
}

pub(crate) struct SignInEdit {
    pub existing: Option<usize>,
    pub record: Box<RawValue>,
    pub rename: Option<(usize, Box<RawValue>)>,
}

pub struct Replacement<'a> {
    /// None inserts only. Updates require the exact previously read record.
    pub previous: Option<&'a SavedLogin>,
    /// Object fields to merge. Omitted fields survive the edit.
    pub record: &'a RawValue,
    /// None preserves existing state on update.
    pub state: Option<LoginState>,
}

/// Scoped to one registered source. Only the trusted host receives this handle.
/// Blocking operations. Perform credential work between get and save, unlocked.
pub trait SavedLogins: Send + Sync {
    /// Check out immediately before use. Never reuse a record across renewals.
    fn get(&self, key: &AccountKey) -> Result<SavedLogin, Error>;
    /// Commit rotated auth for the unmodified checkout, preserving identity and state.
    /// Only this operation may recover a damaged primary in a gateway library.
    fn renew(
        &self,
        previous: &SavedLogin,
        auth: &RawValue,
        plan: Option<&str>,
        now: Timestamp,
    ) -> Result<(), Error>;
    /// Commit both Antigravity credential formats in the same account write.
    fn renew_antigravity(
        &self,
        _previous: &SavedLogin,
        _next: &antigravity::Renewed,
        _now: Timestamp,
    ) -> Result<(), Error> {
        Err(Error::Unavailable)
    }
    /// Check every precondition against the same locked generation before writing once.
    /// Returns stable keys in input order. A single replacement is a batch of one.
    fn save(&self, batch: &[Replacement<'_>], now: Timestamp) -> Result<Vec<AccountKey>, Error>;
    fn remove(&self, previous: &SavedLogin) -> Result<(), Error>;
}
