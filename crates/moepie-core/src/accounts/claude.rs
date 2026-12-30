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
#[doc(hidden)]
pub use readings::{Owners, Usage};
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
use serde_json::{Value, json, value::to_raw_value};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::Arc;
pub use switch::Activation;

pub const ID: &str = "claude";

pub(super) fn lapsed(data: &Value) -> bool {
    identity::lapsed(data)
}

pub(super) fn import_record(auth: Value, profile: Value) -> Result<(Value, String), Error> {
    let record = identity::login(auth, profile)?;
    let seat = identity(&record)?;
    Ok((record, seat))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Hold {
    Preserve,
    Current,
    Release,
}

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
        .join(&format!("{hash:x}")[..16])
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

    fn keep(
        &self,
        rows: &[SavedLogin],
        mut data: Value,
        hold: Hold,
    ) -> Result<Option<AccountKey>, Error> {
        let owner = identity(&data)?;
        let mark = version(&data["auth"])?;
        let mut found = None;
        for row in rows {
            let prior = record(row)?;
            let same = identity(&prior).ok().as_ref() == Some(&owner);
            let same_credential = version(&prior["auth"]).ok().as_ref() == Some(&mark);
            if !same {
                if !same_credential {
                    continue;
                }
                if !identity::fills_account_uuid(&prior["profile"], &data["profile"])? {
                    return Err(Error::Conflict);
                }
            }
            if found.replace((row, prior, same_credential)).is_some() {
                return Err(Error::Conflict);
            }
        }
        let previous = if let Some((row, prior, same_credential)) = found {
            if runs::older(&data["auth"], &prior["auth"])
                || row.hidden && (prior["hidden"] == mark || same_credential)
                || !row.hidden
                    && prior["auth"] == data["auth"]
                    && prior["profile"] == data["profile"]
            {
                if hold != Hold::Preserve {
                    let active = (hold == Hold::Current && !row.hidden && same_credential)
                        .then_some((&row.login.key, mark.as_str()));
                    let patches = Self::held_patches(rows, active, false, None)?;
                    self.save_home_rows(patches)?;
                }
                return Ok((!row.hidden).then(|| row.login.key.clone()));
            }
            data["user"] = row.login.user.clone().into();
            if !same_credential {
                data["lapsed"] = "".into();
                data["refused"] = "".into();
                data["hidden"] = "".into();
            }
            Some(row)
        } else {
            let name = field(&data, "user")?;
            if rows
                .iter()
                .any(|r| r.login.user.to_lowercase() == name.to_lowercase())
            {
                let digest = format!("{:x}", Sha256::digest(owner));
                data["user"] = format!("{name} · {}", &digest[..8]).into();
            }
            data["on"] = true.into();
            None
        };
        data["seen"] = self.clock.now().to_string().into();
        if hold == Hold::Preserve {
            return self.save(previous, &data).map(Some);
        }
        data["held"] = (hold == Hold::Current).into();
        data["heldCredential"] = if hold == Hold::Current {
            mark
        } else {
            String::new()
        }
        .into();
        let except = previous.map(|row| &row.login.key);
        let mut patches = Self::held_patches(rows, None, false, except)?;
        patches.push((previous, data));
        self.save_home_rows(patches)?
            .pop()
            .map(Some)
            .ok_or(Error::Write)
    }

    fn note_home(
        &self,
        active: Option<(&AccountKey, &str)>,
        signed_out: bool,
    ) -> Result<(), Error> {
        let rows = self.rows()?;
        self.save_home_rows(Self::held_patches(&rows, active, signed_out, None)?)?;
        Ok(())
    }

    fn held_patches<'a>(
        rows: &'a [SavedLogin],
        active: Option<(&AccountKey, &str)>,
        signed_out: bool,
        except: Option<&AccountKey>,
    ) -> Result<Vec<(Option<&'a SavedLogin>, Value)>, Error> {
        let mut patches = Vec::new();
        for row in rows
            .iter()
            .filter(|r| !r.hidden && Some(&r.login.key) != except)
        {
            let data = record(row)?;
            let current = version(&data["auth"]).ok();
            let held = identity::string(&data, "heldCredential");
            let patch = if let Some((_, credential)) = active.filter(|(key, credential)| {
                *key == &row.login.key && current.as_deref() == Some(*credential)
            }) {
                if data["held"] == true && held == credential {
                    continue;
                }
                json!({"held": true, "heldCredential": credential})
            } else if data["held"] == true {
                let mut patch = json!({"held": false, "heldCredential": ""});
                if signed_out
                    && !identity::lapsed(&data)
                    && let Some(current) = current.filter(|v| held.is_empty() || held == v)
                {
                    patch["lapsed"] = identity::LOGOUT.into();
                    patch["refused"] = current.into();
                }
                patch
            } else {
                continue;
            };
            patches.push((Some(row), patch));
        }
        Ok(patches)
    }

    fn save_home_rows(
        &self,
        patches: Vec<(Option<&SavedLogin>, Value)>,
    ) -> Result<Vec<AccountKey>, Error> {
        if patches.is_empty() {
            return Ok(Vec::new());
        }
        let raw = patches
            .iter()
            .map(|(_, patch)| to_raw_value(patch))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| Error::InvalidData)?;
        let replacements: Vec<_> = patches
            .iter()
            .zip(&raw)
            .map(|((previous, _), record)| Replacement {
                previous: *previous,
                record,
                state: None,
            })
            .collect();
        self.saved.save(&replacements, self.clock.now())
    }

    pub async fn discover(&self) -> Result<Arc<View>, Error> {
        let rows = self.rows()?;
        if !self.home.dir.try_exists().map_err(|_| Error::Read)?
            && self.home.snapshot().await?.current()?.is_none()
            && Self::held_patches(&rows, None, false, None)?.is_empty()
            && !self
                .library
                .sign_in_root()
                .join("claude-proxy-env.json")
                .try_exists()
                .map_err(|_| Error::Read)?
        {
            return Ok(Arc::new(View {
                present: rows.iter().any(|row| !row.hidden),
                ..View::default()
            }));
        }
        let gate = locks::gate(&self.home.dir).await?;
        let rows = self.rows()?;
        let snapshot = self.home.snapshot().await?;
        let present = rows.iter().any(|r| !r.hidden);
        let Some(data) = snapshot.current()? else {
            if self.home.snapshot().await? != snapshot {
                return Err(Error::Conflict);
            }
            gate.check()?;
            self.note_home(None, true)?;
            self.sync_proxy(None, &gate).await;
            return Ok(Arc::new(View {
                present,
                ..View::default()
            }));
        };
        let owner = identity(&data)?;
        if self.home.snapshot().await? != snapshot {
            return Err(Error::Conflict);
        }
        gate.check()?;
        let active = self.keep(&rows, data, Hold::Current)?;
        if let Some(key) = &active {
            let row = self.visible(key)?;
            self.sync_proxy(Some((&owner, &row.login.user)), &gate)
                .await;
        }
        Ok(Arc::new(View {
            present: present || active.is_some(),
            active,
            owner: Some(owner),
        }))
    }

    pub fn setup_token(&self, input: &str) -> Result<AccountKey, Error> {
        let data = identity::setup_record(input)?;
        self.keep(&self.rows()?, data, Hold::Preserve)?
            .ok_or(Error::Conflict)
    }

    pub async fn forget(&self, key: &AccountKey) -> Result<(), Error> {
        let row = self.visible(key)?;
        let home_gate = locks::gate(&self.home.dir).await?;
        let owner = identity(&record(&row)?)?;
        let switched = self.switch_before_removal(&owner, &home_gate).await?;
        let dir = self.directory(&row)?;
        let gate = locks::gate(&dir.dir).await?;
        let _ = self.handed_over.send(key.clone());
        gate.drain().await?;
        // Handover may have saved a rotation of the outgoing credential.
        // Recheck both identities after the wait, before touching either file.
        let current = self.visible(key)?;
        if current.login.user != row.login.user || identity(&record(&current)?)? != owner {
            return Err(Error::Conflict);
        }
        let active = self.home.snapshot().await?.current()?;
        home_gate.check()?;
        gate.check()?;
        let active = active.as_ref().map(identity).transpose()?;
        if active.as_ref() == Some(&owner) || switched.is_some() && active != switched {
            return Err(Error::Conflict);
        }
        let profile = location::read(&dir.profile)?;
        let data = record(&current)?;
        runs::same_profile(profile.as_ref(), &data)?;
        self.saved.remove(&current)?;
        self.invalidate(key);
        dir.clear_admitted(&gate).await?;
        if location::read(&dir.profile)? != profile {
            return Err(Error::Conflict);
        }
        if let Some(mut profile) = profile
            && profile
                .as_object_mut()
                .is_some_and(|v| v.remove("oauthAccount").is_some())
        {
            location::write(&dir.profile, Some(&profile))?;
        }
        Ok(())
    }
}

pub fn setup_connection(input: &str) -> Result<Connection, logins::Error> {
    identity::connection(&identity::setup_record(input)?)
}
