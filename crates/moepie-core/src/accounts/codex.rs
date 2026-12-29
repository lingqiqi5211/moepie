//! Only explicitly selected directories may touch Codex's local storage.
mod identity;
pub(crate) mod legacy;
mod login;
pub use login::Pending;
pub mod maintenance;
mod operations;
mod projection;
mod renewal;
pub use renewal::{Checkout, renewable};
mod storage;
use super::{AccountKey, Error as AccountError, Library, Login, SavedLogin, Source, normalized};
use crate::{
    clock::Timestamp,
    fs_store::{self, Access},
    logins::Error,
    providers::{ProviderSet, ProviderSettings},
    secrets::Security,
};
use identity::Record;
pub use identity::{Auth, challenge, naming, saved_seat};
pub(crate) use projection::local_id;
pub use projection::{Observation, View};
use serde_json::value::RawValue;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use storage::Capture;

pub const ID: &str = "codex";
pub fn provider() -> ProviderSettings {
    let mut p = ProviderSettings::new(ID);
    p.account_only = true;
    p
}
pub fn eligible(set: &ProviderSet) -> bool {
    set.providers
        .iter()
        .filter(|p| p.id.eq_ignore_ascii_case(ID))
        .all(|p| {
            p.id == ID && p.account_only && p.enabled && p.keys.is_empty() && p.preset.is_none()
        })
}
#[derive(Clone)]
pub struct Codex {
    home: PathBuf,
    main: PathBuf,
    security: Option<Arc<Security>>,
    cache: Arc<storage::Cache>,
}
impl Codex {
    /// No environment fallbacks. A missing keychain backend never invokes a system tool.
    pub fn isolated(home: &Path, main: PathBuf, security: Option<Security>) -> Self {
        Self {
            home: home.to_owned(),
            main,
            security: security.map(Arc::new),
            cache: Arc::default(),
        }
    }
    pub fn retry_keychain(&self) {
        self.cache.clear()
    }
    fn allowed(root: &Path) -> Result<(), Error> {
        if super::disk::Disk::new(root, Arc::new(crate::clock::SystemClock)).disabled()? {
            return Err(Error::Unavailable);
        }
        Ok(())
    }
}
