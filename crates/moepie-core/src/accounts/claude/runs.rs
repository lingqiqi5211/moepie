use super::{
    AccountKey, Claude, Error, Location, SavedLogin, field,
    identity::{self, identity, record, version},
    location::{self, Snapshot},
    locks,
};
use crate::proc::Command;
use serde_json::{Value, json};
use std::path::Path;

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
    _mark: locks::Mark,
}

pub(super) fn older(candidate: &Value, saved: &Value) -> bool {
    let expiry = |v: &Value| v["claudeAiOauth"]["expiresAt"].as_i64().unwrap_or(0);
    expiry(candidate) > 0 && expiry(candidate) < expiry(saved)
}

fn same_profile(snapshot: &Snapshot, data: &Value) -> Result<(), Error> {
    let Some(profile) = &snapshot.profile else {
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
    ) -> Result<(SavedLogin, bool), Error> {
        let state = dir.snapshot().await?;
        let data = record(row)?;
        same_profile(&state, &data)?;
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
        let plan = field(&auth["claudeAiOauth"], "subscriptionType")?;
        if old != new || !plan.is_empty() && plan != row.login.plan {
            let mut patch = json!({"auth":auth});
            if old != new {
                patch["renewed"] = self.clock.now().to_string().into();
                patch["lapsed"] = "".into();
                patch["refused"] = "".into();
            }
            if !plan.is_empty() {
                patch["plan"] = plan.into();
            }
            self.save(Some(row), &patch)?;
        }
        let now = self.visible(&row.login.key)?;
        if version(&record(&now)?["auth"])? != new {
            return Err(Error::Conflict);
        }
        Ok((now, true))
    }

    async fn seed(&self, row: &SavedLogin, dir: &Location) -> Result<Value, Error> {
        let (current, exists) = self.sync_dir(row, dir).await?;
        let data = record(&current)?;
        if identity::lapsed(&data) {
            return Err(Error::Unavailable);
        }
        if !exists {
            dir.clear().await?;
            location::write(&dir.dir.join(".credentials.json"), Some(&data["auth"]))?;
        }
        if !dir.profile.try_exists().map_err(|_| Error::Read)? {
            location::write(
                &dir.profile,
                Some(&json!({"oauthAccount":data["profile"],"hasCompletedOnboarding":true})),
            )?;
        }
        Ok(data)
    }

    pub async fn prepare_run(&self, key: &AccountKey, purpose: Purpose) -> Result<Run, Error> {
        let first = self.visible(key)?;
        let isolated = self.directory(&first)?;
        let _gate = locks::gate(&isolated.dir).await?;
        let row = self.visible(key)?;
        let mut data = record(&row)?;
        if row.login.user != first.login.user || identity::lapsed(&data) {
            return Err(Error::Conflict);
        }
        let setup = data["auth"]["setupToken"].as_str().map(str::to_owned);
        let mut active = false;
        let mut dir = isolated.clone();
        if setup.is_some() {
            if purpose != Purpose::Reply {
                return Err(Error::Unavailable);
            }
            location::create(&dir.dir)?;
            dir.clear().await?;
            location::write(&dir.profile, Some(&json!({"hasCompletedOnboarding":true})))?;
        } else if let Some(current) = self.home.snapshot().await?.current()?
            && identity(&current)? == identity(&data)?
        {
            if version(&current["auth"])? != version(&data["auth"])? {
                return Err(Error::Conflict);
            }
            active = true;
            dir = self.home.clone();
        } else {
            location::create(&dir.dir)?;
            data = self.seed(&row, &dir).await?;
        }
        let mark = locks::mark(&isolated.dir).await?;
        Ok(Run {
            host: self.clone(),
            key: key.clone(),
            user: row.login.user,
            owner: identity(&data)?,
            credential: version(&data["auth"])?,
            dir,
            setup,
            active,
            _mark: mark,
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
        let row = self.host.visible(&self.key)?;
        let data = record(&row)?;
        if version(&data["auth"])? != self.credential || identity(&data)? != self.owner {
            return Err(Error::Conflict);
        }
        if self.active {
            let current = self
                .dir
                .snapshot()
                .await?
                .current()?
                .ok_or(Error::Conflict)?;
            if identity(&current)? != self.owner {
                return Err(Error::Conflict);
            }
        }
        if self.setup.is_none() {
            let (_, valid) = self.host.sync_dir(&row, &self.dir).await?;
            if !valid {
                return Err(Error::Conflict);
            }
        }
        if rejected && version(&record(&self.host.visible(&self.key)?)?["auth"])? == self.credential
        {
            self.host.save(
                Some(&row),
                &json!({"lapsed":identity::REFUSED,"refused":self.credential}),
            )?;
        }
        Ok(())
    }
}
