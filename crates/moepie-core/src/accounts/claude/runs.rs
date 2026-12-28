use super::{
    AccountKey, Claude, Error, Location, SavedLogin, field,
    identity::{self, identity, record, version},
    location::{self, Snapshot},
    locks,
};
use crate::proc::Command;
use serde_json::{Value, json};
use std::{path::Path, sync::Mutex};

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum Purpose {
    Usage,
    WarmUp,
    Reply,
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
    pub(super) mark: locks::Mark,
    pub(super) observed: Mutex<Option<u64>>,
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
        // Take the home gate before any saved-directory gate. Keep it until a
        // run using the home is visible to a handover in another process.
        let first = self.visible(key)?;
        let home_gate = locks::gate(&self.home.dir).await?;
        let isolated = self.directory(&first)?;
        let gate = locks::gate(&isolated.dir).await?;
        home_gate.check()?;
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
        } else {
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
        }
        let mark = if active { &home_gate } else { &gate }.mark().await?;
        Ok(Run {
            host: self.clone(),
            key: key.clone(),
            user: row.login.user,
            owner: identity(&data)?,
            credential: version(&data["auth"])?,
            dir,
            setup,
            active,
            mark,
            observed: Mutex::new(None),
        })
    }
}

impl Run {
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

    pub async fn finish(self, rejected: bool) -> Result<(), Error> {
        self.finish_with_owner(rejected).await.map(|_| ())
    }

    pub(super) async fn finish_with_owner(self, rejected: bool) -> Result<String, Error> {
        self.mark.check()?;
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
