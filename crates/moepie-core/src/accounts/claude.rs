//! Claude Code owns sign-in and refresh. Keep its directory and service
//! names compatible with the 0.1.x accounts already on disk.

mod browser;
pub use browser::{Link, browser};
mod identity;
mod location;
mod locks;
mod process;
mod proxy;
mod readings;
mod runs;
mod switch;
pub use readings::{Limit, Reading};
mod reset;
pub mod usage;

use super::{AccountKey, Error, Library, Replacement, SavedLogin, SavedLogins};
use crate::{
    clock::Clock,
    logins::{self, Connection},
};
use icu_normalizer::ComposingNormalizer;
pub use identity::{View, naming, seat, sign_in_lost};
use identity::{field, identity, record, version};
pub use location::{Location, Security};
pub use process::{Cli, SignIn};
pub use runs::{Purpose, Run};
use serde_json::{Value, value::to_raw_value};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::Arc;
pub use switch::Activation;

pub const ID: &str = "claude";

pub fn provider() -> crate::providers::ProviderSettings {
    let mut p = crate::providers::ProviderSettings::new(ID);
    p.account_only = true;
    p
}

pub fn eligible(set: &crate::providers::ProviderSet) -> bool {
    set.providers
        .iter()
        .filter(|p| p.id.eq_ignore_ascii_case(ID))
        .all(|p| {
            p.id == ID && p.account_only && p.enabled && p.preset.is_none() && p.keys.is_empty()
        })
}

pub fn account_dir(root: &Path, user: &str) -> PathBuf {
    let hash = Sha256::digest(user.trim().to_lowercase().as_bytes());
    root.join("claude-accounts")
        .join(format!("{hash:x}")[..16].to_owned())
}

pub fn directory_service(dir: &str) -> String {
    let normalized = ComposingNormalizer::new_nfc().normalize(dir);
    let hash = Sha256::digest(normalized.as_bytes());
    format!("Claude Code-credentials-{}", &format!("{hash:x}")[..8])
}

#[derive(Clone)]
pub struct Claude {
    library: Arc<Library>,
    saved: Arc<dyn SavedLogins>,
    home: Location,
    clock: Arc<dyn Clock>,
    cache: Arc<readings::Cache>,
    handed_over: tokio::sync::broadcast::Sender<AccountKey>,
}

impl Claude {
    pub fn new(
        library: Arc<Library>,
        home: Location,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, Error> {
        let saved = library.saved("claude")?;
        Ok(Self {
            library,
            saved,
            home,
            clock,
            cache: Arc::default(),
            handed_over: tokio::sync::broadcast::channel(16).0,
        })
    }

    pub fn handovers(&self) -> tokio::sync::broadcast::Receiver<AccountKey> {
        self.handed_over.subscribe()
    }

    fn rows(&self) -> Result<Vec<SavedLogin>, Error> {
        self.library.sign_in_rows("claude")
    }

    fn visible(&self, key: &AccountKey) -> Result<SavedLogin, Error> {
        let row = self.saved.get(key)?;
        if row.hidden {
            return Err(Error::NotFound);
        }
        Ok(row)
    }

    fn directory(&self, row: &SavedLogin) -> Result<Location, Error> {
        self.home
            .child(&account_dir(self.library.sign_in_root(), &row.login.user))
    }

    fn save(&self, previous: Option<&SavedLogin>, value: &Value) -> Result<AccountKey, Error> {
        let record = to_raw_value(value).map_err(|_| Error::InvalidData)?;
        self.saved
            .save(
                &[Replacement {
                    previous,
                    record: &record,
                    state: None,
                }],
                self.clock.now(),
            )?
            .pop()
            .ok_or(Error::Write)
    }

    fn keep(&self, rows: &[SavedLogin], mut data: Value) -> Result<Option<AccountKey>, Error> {
        let owner = identity(&data)?;
        let mark = version(&data["auth"])?;
        let mut found = None;
        for row in rows {
            let prior = record(row)?;
            let same = identity(&prior).ok().as_ref() == Some(&owner);
            if !same && version(&prior["auth"]).ok().as_ref() == Some(&mark) {
                return Err(Error::Conflict);
            }
            if !same {
                continue;
            }
            if found.is_some() {
                return Err(Error::Conflict);
            }
            if row.hidden
                && (prior["hidden"] == mark || version(&prior["auth"]).ok().as_ref() == Some(&mark))
            {
                return Ok(None);
            }
            if !row.hidden && prior["auth"] == data["auth"] && prior["profile"] == data["profile"] {
                return Ok(Some(row.login.key.clone()));
            }
            data["user"] = row.login.user.clone().into();
            if version(&prior["auth"]).ok().as_ref() != Some(&mark) {
                data["lapsed"] = "".into();
                data["refused"] = "".into();
                data["hidden"] = "".into();
            }
            found = Some(row);
        }
        if found.is_none() {
            let name = field(&data, "user")?;
            if rows
                .iter()
                .any(|r| r.login.user.to_lowercase() == name.to_lowercase())
            {
                let digest = format!("{:x}", Sha256::digest(owner));
                data["user"] = format!("{name} · {}", &digest[..8]).into();
            }
            data["on"] = true.into();
        }
        data["seen"] = self.clock.now().to_string().into();
        self.save(found, &data).map(Some)
    }

    pub async fn discover(&self) -> Result<Arc<View>, Error> {
        let rows = self.rows()?;
        let snapshot = self.home.snapshot().await?;
        let present = rows.iter().any(|r| !r.hidden);
        let Some(data) = snapshot.current()? else {
            self.sync_proxy(None).await;
            return Ok(Arc::new(View {
                present,
                ..View::default()
            }));
        };
        let owner = identity(&data)?;
        if self.home.snapshot().await? != snapshot {
            return Err(Error::Conflict);
        }
        let active = self.keep(&rows, data)?;
        if let Some(key) = &active {
            let row = self.visible(key)?;
            self.sync_proxy(Some((&owner, &row.login.user))).await;
        }
        Ok(Arc::new(View {
            present: present || active.is_some(),
            active,
            owner: Some(owner),
        }))
    }

    pub fn setup_token(&self, input: &str) -> Result<AccountKey, Error> {
        let data = identity::setup_record(input)?;
        self.keep(&self.rows()?, data)?.ok_or(Error::Conflict)
    }

    pub async fn forget(&self, key: &AccountKey) -> Result<(), Error> {
        let row = self.visible(key)?;
        let owner = identity(&record(&row)?)?;
        let switched = self.switch_before_removal(&owner).await?;
        let dir = self.directory(&row)?;
        let _gate = locks::gate(&dir.dir).await?;
        let _ = self.handed_over.send(key.clone());
        locks::drain(&dir.dir).await?;
        // Handover may have saved a rotation of the outgoing credential.
        // Recheck both identities after the wait, before touching either file.
        let current = self.visible(key)?;
        if current.login.user != row.login.user || identity(&record(&current)?)? != owner {
            return Err(Error::Conflict);
        }
        let active = self.home.snapshot().await?.current()?;
        let active = active.as_ref().map(identity).transpose()?;
        if active.as_ref() == Some(&owner) || switched.is_some() && active != switched {
            return Err(Error::Conflict);
        }
        self.saved.remove(&current)?;
        self.invalidate(key);
        dir.clear().await?;
        Ok(())
    }
}

pub fn setup_connection(input: &str) -> Result<Connection, logins::Error> {
    identity::connection(&identity::setup_record(input)?)
}
