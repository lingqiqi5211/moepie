use super::{
    AccountKey, Claude, Error, Location, SavedLogin, field,
    identity::{self, identity, record, version},
    location::{self, Snapshot},
    locks,
};
use crate::proc::Command;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, io, io::Read, path::Path, sync::Mutex};

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum Purpose {
    Usage,
    WarmUp,
    Reply,
}

#[derive(Clone, Copy)]
enum Placement<'a> {
    Native,
    ManagedFiles(&'a str),
}

/// Keep this guard until after the CLI (including descendants) has stopped.
/// The explicit finish also synchronizes a refresh on a failed request.
pub struct Run {
    pub(super) host: Claude,
    pub(super) key: AccountKey,
    user: String,
    pub(super) owner: String,
    pub(super) credential: String,
    dir: Location,
    pub(super) setup: Option<String>,
    active: bool,
    guest: Option<String>,
    pub(super) mark: locks::Mark,
    pub(super) observed: Mutex<Option<u64>>,
}

fn same_resume_directory(pinned: &fs::File, path: &Path) -> io::Result<bool> {
    let held = pinned.metadata()?;
    let named = fs::symlink_metadata(path)?;
    if !named.is_dir() || named.file_type().is_symlink() {
        return Ok(false);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok((held.dev(), held.ino()) == (named.dev(), named.ino()))
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // The pinned handle denies rename or replacement of this directory.
        Ok(named.file_attributes() & 0x400 == 0 && held.created()? == named.created()?)
    }
}

fn resume_settings(path: &Path) -> Result<Option<[u8; 32]>, Error> {
    const MAX: usize = 4 * 1024 * 1024;
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(Error::Read),
    };
    if !metadata.is_file() || metadata.len() > MAX as u64 {
        return Err(Error::Read);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return Err(Error::Read);
        }
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .and_then(|file| file.take((MAX + 1) as u64).read_to_end(&mut bytes))
        .map_err(|_| Error::Read)?;
    if bytes.len() > MAX {
        return Err(Error::Read);
    }
    Ok(Some(Sha256::digest(bytes).into()))
}

pub(super) fn older(candidate: &Value, saved: &Value) -> bool {
    let expiry = |v: &Value| v["claudeAiOauth"]["expiresAt"].as_i64().unwrap_or(0);
    expiry(candidate) > 0 && expiry(candidate) < expiry(saved)
}

pub(super) fn same_profile(profile: Option<&Value>, data: &Value) -> Result<(), Error> {
    let Some(profile) = profile else {
        return Ok(());
    };
    let Some(actual) = profile.get("oauthAccount") else {
        return Ok(());
    };
    for key in ["accountUuid", "organizationUuid", "emailAddress"] {
        let saved = field(&data["profile"], key)?;
        let live = field(actual, key)?;
        if !saved.eq_ignore_ascii_case(live) {
            return Err(Error::Conflict);
        }
    }
    Ok(())
}

impl Claude {
    pub(super) async fn sync_dir(
        &self,
        row: &SavedLogin,
        dir: &Location,
        gate: &locks::Gate,
    ) -> Result<(SavedLogin, bool), Error> {
        let snapshot = dir.snapshot().await?;
        gate.check()?;
        self.sync_snapshot(row, snapshot, false)
    }

    pub(super) fn sync_snapshot(
        &self,
        row: &SavedLogin,
        state: Snapshot,
        active: bool,
    ) -> Result<(SavedLogin, bool), Error> {
        let data = record(row)?;
        let actual = state.profile.as_ref().and_then(|v| v.get("oauthAccount"));
        let upgraded = match (actual, &state.auth) {
            (Some(profile), Some(auth)) if !active && !identity::cleared(auth) => {
                version(auth)? == version(&data["auth"])?
                    && identity::fills_account_uuid(&data["profile"], profile)?
            }
            _ => false,
        };
        if !upgraded {
            same_profile(state.profile.as_ref(), &data)?;
        }
        let Some(auth) = state.auth else {
            return Ok((self.visible(&row.login.key)?, false));
        };
        let old = version(&data["auth"])?;
        if identity::cleared(&auth) {
            self.save(
                Some(row),
                &json!({"lapsed":identity::REFUSED,"refused":old}),
            )?;
            return Err(Error::Unavailable);
        }
        if older(&auth, &data["auth"]) {
            return Ok((self.visible(&row.login.key)?, false));
        }
        let new = version(&auth)?;
        let reported_plan = field(&auth["claudeAiOauth"], "subscriptionType")?;
        let plan = (!reported_plan.is_empty()).then_some(reported_plan);
        if upgraded || old != new || plan.is_some_and(|plan| plan != row.login.plan) {
            let mut patch = json!({"auth":auth});
            if upgraded {
                patch["profile"] =
                    state.profile.as_ref().ok_or(Error::InvalidData)?["oauthAccount"].clone();
            }
            let profile = patch.get("profile").unwrap_or(&data["profile"]);
            let effective_plan = plan.unwrap_or(&row.login.plan);
            identity(&json!({"profile":profile, "auth":auth, "plan":effective_plan}))?;
            if old != new {
                patch["renewed"] = self.clock.now().to_string().into();
                patch["lapsed"] = "".into();
                patch["refused"] = "".into();
                if active && data["held"] == true {
                    patch["heldCredential"] = new.clone().into();
                }
            }
            if let Some(plan) = plan {
                patch["plan"] = plan.into();
            }
            self.save(Some(row), &patch)?;
        }
        let now = self.visible(&row.login.key)?;
        let saved = record(&now)?;
        same_profile(state.profile.as_ref(), &saved)?;
        if version(&saved["auth"])? != new {
            return Err(Error::Conflict);
        }
        Ok((now, true))
    }

    async fn seed(
        &self,
        row: &SavedLogin,
        dir: &Location,
        gate: &locks::Gate,
    ) -> Result<Value, Error> {
        let (current, exists) = self.sync_dir(row, dir, gate).await?;
        let data = record(&current)?;
        if identity::lapsed(&data) {
            return Err(Error::Unavailable);
        }
        if !exists {
            dir.clear_admitted(gate).await?;
            location::write(&dir.dir.join(".credentials.json"), Some(&data["auth"]))?;
        }
        let mut profile = location::read(&dir.profile)?.unwrap_or_else(|| json!({}));
        same_profile(Some(&profile), &data)?;
        if profile.get("oauthAccount").is_none() {
            profile["oauthAccount"] = data["profile"].clone();
            profile["hasCompletedOnboarding"] = true.into();
            location::write(&dir.profile, Some(&profile))?;
        }
        Ok(data)
    }

    pub async fn prepare_run(&self, key: &AccountKey, purpose: Purpose) -> Result<Run, Error> {
        self.prepare_run_in(key, purpose, Placement::Native).await
    }

    /// Admit a guest reply from Magpie's saved account files. A guest may not
    /// open the local home login or fall back to system credential storage.
    #[doc(hidden)]
    pub async fn prepare_guest_reply(&self, key: &AccountKey, nonce: &str) -> Result<Run, Error> {
        self.prepare_run_in(key, Purpose::Reply, Placement::ManagedFiles(nonce))
            .await
    }

    async fn prepare_run_in(
        &self,
        key: &AccountKey,
        purpose: Purpose,
        placement: Placement<'_>,
    ) -> Result<Run, Error> {
        // A native run takes the home gate first, before any saved-directory
        // gate. A guest uses only the saved directory and its run mark.
        let first = self.visible(key)?;
        let (home_gate, isolated) = match placement {
            Placement::Native => (
                Some(locks::gate(&self.home.dir).await?),
                self.directory(&first)?,
            ),
            Placement::ManagedFiles(_) => (
                None,
                Location::isolated(
                    &super::account_dir(self.library.sign_in_root(), &first.login.user),
                    None,
                )?,
            ),
        };
        let gate = locks::gate(&isolated.dir).await?;
        gate.admit_guest_state().await?;
        if matches!(placement, Placement::ManagedFiles(_)) {
            gate.drain().await?;
        }
        if let Some(home_gate) = &home_gate {
            home_gate.check()?;
        }
        let row = self.visible(key)?;
        let mut data = record(&row)?;
        if row.login.user != first.login.user {
            return Err(Error::Conflict);
        }
        let setup = data["auth"]["setupToken"].as_str().map(str::to_owned);
        let mut active = false;
        let mut dir = isolated.clone();
        if setup.is_some() {
            if purpose != Purpose::Reply || identity::lapsed(&data) {
                return Err(Error::Unavailable);
            }
            dir.clear_admitted(&gate).await?;
            location::write(&dir.profile, Some(&json!({"hasCompletedOnboarding":true})))?;
        } else if let Some(home_gate) = &home_gate {
            let home = self.home.snapshot().await?;
            home_gate.check()?;
            if let Some(current) = home.current()?
                && identity(&current)? == identity(&data)?
            {
                if older(&current["auth"], &data["auth"]) {
                    return Err(Error::Conflict);
                }
                if version(&current["auth"])? != version(&data["auth"])? {
                    let (updated, valid) = self.sync_snapshot(&row, home, true)?;
                    if !valid {
                        return Err(Error::Conflict);
                    }
                    data = record(&updated)?;
                }
                if identity::lapsed(&data) {
                    return Err(Error::Unavailable);
                }
                active = true;
                dir = self.home.clone();
            } else {
                data = self.seed(&row, &dir, &gate).await?;
            }
        } else {
            data = self.seed(&row, &dir, &gate).await?;
        }
        let mark = home_gate
            .as_ref()
            .filter(|_| active)
            .unwrap_or(&gate)
            .mark()
            .await?;
        let guest = match placement {
            Placement::ManagedFiles(nonce) => {
                gate.reserve_guest(nonce)?;
                Some(nonce.to_owned())
            }
            Placement::Native => None,
        };
        Ok(Run {
            host: self.clone(),
            key: key.clone(),
            user: row.login.user,
            owner: identity(&data)?,
            credential: version(&data["auth"])?,
            dir,
            setup,
            active,
            guest,
            mark,
            observed: Mutex::new(None),
        })
    }
}

impl Run {
    /// Create an in-process comparison for a later, independently acquired
    /// lease. The comparison owns no account lease or raw credential.
    #[doc(hidden)]
    pub fn resume_check(&self) -> Result<impl Fn(&Run) -> bool + Send + Sync + use<>, Error> {
        self.mark.check()?;
        let directory = self.directory().canonicalize().map_err(|_| Error::Lock)?;
        #[cfg(unix)]
        let pinned = fs::File::open(&directory).map_err(|_| Error::Lock)?;
        #[cfg(windows)]
        let pinned =
            crate::fs_store::pin_directory_for_read(&directory).map_err(|_| Error::Lock)?;
        let key = self.key.clone();
        let owner = self.owner.clone();
        let credential = self.credential.clone();
        let profile = self.dir.profile.clone();
        let active = self.active;
        let settings_path = directory.join("settings.json");
        let settings = resume_settings(&settings_path)?;
        let profile_state = resume_settings(&profile)?;
        self.mark.check()?;
        Ok(move |run: &Run| {
            run.key == key
                && run.owner == owner
                && run.credential == credential
                && run.dir.profile == profile
                && run.active == active
                && run.mark.check().is_ok()
                && run
                    .directory()
                    .canonicalize()
                    .is_ok_and(|path| path == directory)
                && same_resume_directory(&pinned, &directory).unwrap_or(false)
                && resume_settings(&settings_path).is_ok_and(|current| current == settings)
                && resume_settings(&profile).is_ok_and(|current| current == profile_state)
                && run.mark.check().is_ok()
        })
    }

    pub fn user(&self) -> &str {
        &self.user
    }
    pub fn directory(&self) -> &Path {
        &self.dir.dir
    }
    pub fn active(&self) -> bool {
        self.active
    }
    pub fn apply(&self, command: Command) -> Command {
        let mut cmd = super::process::clean(command);
        if !self.active || self.dir.profile.starts_with(&self.dir.dir) {
            cmd = cmd.env("CLAUDE_CONFIG_DIR", &self.dir.dir);
        }
        if let Some(t) = &self.setup {
            cmd = cmd.env("CLAUDE_CODE_OAUTH_TOKEN", t);
        }
        cmd
    }

    /// Record the ownership transfer before the host sends a guest launch.
    #[doc(hidden)]
    pub fn arm_guest(&self) -> Result<(), Error> {
        let nonce = self.guest.as_deref().ok_or(Error::Lock)?;
        self.mark.arm_guest(nonce)
    }

    pub async fn finish(self, rejected: bool) -> Result<(), Error> {
        let reclaim = self
            .guest
            .as_deref()
            .is_some_and(|nonce| self.mark.guest_can_finish(nonce).is_ok())
            .then(|| self.dir.dir.clone());
        let result = self.finish_with_owner(rejected).await.map(|_| ());
        if let Some(dir) = reclaim {
            // The run mark has been dropped. If a handover holds this gate,
            // its own drain will finish reclaiming the same proof.
            let _ = tokio::time::timeout(std::time::Duration::from_secs(2), async {
                locks::gate(&dir).await?.admit_guest_state().await
            })
            .await;
        }
        result
    }

    pub(super) async fn finish_with_owner(self, rejected: bool) -> Result<String, Error> {
        self.mark.check()?;
        if let Some(nonce) = &self.guest {
            self.mark.guest_can_finish(nonce)?;
        }
        let row = self.host.visible(&self.key)?;
        let data = record(&row)?;
        let mut owner = self.owner.clone();
        if version(&data["auth"])? != self.credential || identity(&data)? != owner {
            return Err(Error::Conflict);
        }
        let mut credentials_cleared = false;
        if self.setup.is_none() {
            let state = self.dir.snapshot().await?;
            self.mark.check()?;
            let cleared = state.auth.as_ref().is_some_and(identity::cleared);
            if self.active {
                if let Some(current) = state.current()? {
                    if identity(&current)? != owner {
                        return Err(Error::Conflict);
                    }
                } else if !(cleared || rejected)
                    || state
                        .profile
                        .as_ref()
                        .and_then(|v| v.get("oauthAccount"))
                        .is_none()
                {
                    return Err(Error::Conflict);
                }
            }
            if cleared || state.auth.is_none() && rejected {
                same_profile(state.profile.as_ref(), &data)?;
                credentials_cleared = true;
            } else {
                let (saved, valid) = self.host.sync_snapshot(&row, state, self.active)?;
                if !valid {
                    return Err(Error::Conflict);
                }
                owner = identity(&record(&saved)?)?;
            }
        }
        if (rejected || credentials_cleared)
            && version(&record(&self.host.visible(&self.key)?)?["auth"])? == self.credential
        {
            self.mark.check()?;
            self.host.save(
                Some(&row),
                &json!({"lapsed":identity::REFUSED,"refused":self.credential}),
            )?;
        }
        if credentials_cleared {
            return Err(Error::Unavailable);
        }
        if owner != self.owner {
            self.follow_observed_owner(&owner);
        }
        Ok(owner)
    }
}
