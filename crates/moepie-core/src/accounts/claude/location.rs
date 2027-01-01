//! All locations, including the security executable, are supplied by the host.
use super::{
    directory_service,
    identity::{cleared, field, login, version},
};
use crate::{
    accounts::Error,
    fs_store::{self, Access},
    proc::Command as Tool,
    secrets::{self, Mode},
};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Clone)]
pub struct Security {
    program: PathBuf,
    script: Option<PathBuf>,
    account: String,
}

impl Security {
    pub fn new(program: PathBuf, user: &str) -> Self {
        let account = if !user.is_empty()
            && user
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        {
            user
        } else {
            "claude-code-user"
        };
        Self {
            program,
            script: None,
            account: account.into(),
        }
    }

    #[doc(hidden)]
    pub fn with_script(mut self, script: &Path) -> Self {
        assert!(script.is_absolute() && self.script.is_none());
        self.script = Some(script.to_owned());
        self
    }

    fn command(&self, op: &str, service: &str) -> Tool {
        Tool::new(&self.program).args([op, "-s", service, "-a", &self.account])
    }

    async fn get(&self, service: &str) -> Result<Option<(Value, bool)>, Error> {
        let out = self
            .command("find-generic-password", service)
            .arg("-w")
            .output(Duration::from_secs(15))
            .await
            .map_err(|_| Error::Read)?;
        if out.status.code() == Some(44) {
            return Ok(None);
        }
        if !out.status.success() {
            return Err(Error::Read);
        }
        let raw = out.stdout.trim_ascii();
        if raw.starts_with(b"{") {
            return Ok(Some((decode(raw)?, false)));
        }
        let (pairs, remainder) = raw.as_chunks::<2>();
        if !remainder.is_empty() || !raw.iter().all(u8::is_ascii_hexdigit) {
            return Err(Error::InvalidData);
        }
        let bytes: Vec<_> = pairs
            .iter()
            .map(|s| u8::from_str_radix(std::str::from_utf8(s).unwrap(), 16).unwrap())
            .collect();
        Ok(Some((decode(&bytes)?, true)))
    }

    async fn put(&self, service: &str, value: Option<&Value>) -> Result<(), Error> {
        let store = secrets::Security::commands(
            self.program.clone(),
            self.script.clone(),
            Duration::from_secs(15),
        );
        match value {
            Some(v) => {
                store
                    .write(
                        (service, &self.account),
                        v.to_string().as_bytes(),
                        Mode::Upsert,
                    )
                    .await
            }
            None => store.remove(service, &self.account).await,
        }
        .map_err(|_| Error::Write)
    }
}

pub(super) fn create(dir: &Path) -> Result<(), Error> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder
        .recursive(true)
        .create(dir)
        .map_err(|_| Error::Write)
}

fn decode(raw: &[u8]) -> Result<Value, Error> {
    let data: Value = serde_json::from_slice(raw).map_err(|_| Error::InvalidData)?;
    if !data.is_object() {
        return Err(Error::InvalidData);
    }
    Ok(data)
}

pub(super) fn read(path: &Path) -> Result<Option<Value>, Error> {
    fs_store::read(path)
        .map_err(|_| Error::Read)?
        .as_deref()
        .map(decode)
        .transpose()
}

pub(super) fn write(path: &Path, value: Option<&Value>) -> Result<(), Error> {
    match value {
        Some(v) => {
            let mut bytes = serde_json::to_vec(v).map_err(|_| Error::InvalidData)?;
            bytes.push(b'\n');
            fs_store::write_atomic(path, &bytes, Access::Private).map_err(|_| Error::Write)
        }
        None => match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(_) => Err(Error::Write),
        },
    }
}

#[derive(Clone)]
pub struct Location {
    pub(super) dir: PathBuf,
    pub(super) profile: PathBuf,
    keychain: Option<(Security, String)>,
}

#[derive(Clone, PartialEq)]
pub(super) struct Snapshot {
    pub auth: Option<Value>,
    pub profile: Option<Value>,
    keychain: bool,
}

impl Snapshot {
    pub fn current(&self) -> Result<Option<Value>, Error> {
        let Some(auth) = &self.auth else {
            return Ok(None);
        };
        if cleared(auth) {
            return Ok(None);
        }
        let profile = self.profile.as_ref().ok_or(Error::InvalidData)?;
        login(auth.clone(), profile["oauthAccount"].clone()).map(Some)
    }
}

impl Location {
    pub fn home(
        home: &Path,
        config: Option<&Path>,
        security: Option<Security>,
    ) -> Result<Self, Error> {
        if let Some(dir) = config {
            return Self::isolated(dir, security);
        }
        Ok(Self {
            dir: home.join(".claude"),
            profile: home.join(".claude.json"),
            keychain: security.map(|s| (s, "Claude Code-credentials".into())),
        })
    }

    pub(super) fn isolated(dir: &Path, security: Option<Security>) -> Result<Self, Error> {
        let service = directory_service(dir.to_str().ok_or(Error::InvalidData)?);
        Ok(Self {
            dir: dir.to_owned(),
            profile: dir.join(".claude.json"),
            keychain: security.map(|s| (s, service)),
        })
    }

    pub(super) fn child(&self, dir: &Path) -> Result<Self, Error> {
        Self::isolated(dir, self.keychain.as_ref().map(|(s, _)| s.clone()))
    }

    fn file(&self) -> PathBuf {
        self.dir.join(".credentials.json")
    }

    async fn credentials(&self) -> Result<(Option<Value>, bool), Error> {
        let item = match &self.keychain {
            Some((s, name)) => s.get(name).await?,
            None => None,
        };
        let (auth, keychain) = match item {
            Some((v, false)) => (Some(v), true),
            fallback => match read(&self.file())? {
                Some(v) => (Some(v), false),
                None => (fallback.map(|(v, _)| v), self.keychain.is_some()),
            },
        };
        if let Some(v) = &auth
            && !cleared(v)
        {
            version(v)?;
        }
        Ok((auth, keychain))
    }

    pub(super) async fn snapshot(&self) -> Result<Snapshot, Error> {
        let profile = read(&self.profile)?;
        let (auth, keychain) = self.credentials().await?;
        Ok(Snapshot {
            auth,
            profile,
            keychain,
        })
    }

    pub(super) async fn clear(&self) -> Result<(), Error> {
        self.clear_if(|| Ok(())).await
    }

    pub(super) async fn clear_admitted(&self, gate: &super::locks::Gate) -> Result<(), Error> {
        self.clear_if(|| gate.check()).await
    }

    async fn clear_if(&self, check: impl Fn() -> Result<(), Error>) -> Result<(), Error> {
        check()?;
        if let Some((security, name)) = &self.keychain {
            security.put(name, None).await?;
        }
        check()?;
        write(&self.file(), None)
    }

    pub(super) async fn install(
        &self,
        before: &Snapshot,
        data: &Value,
        leases: (&super::locks::Locks, &super::locks::Gate),
    ) -> Result<(), Error> {
        let check = || {
            leases.1.check()?;
            leases.0.check()
        };
        let mut profile = before.profile.clone().unwrap_or_else(|| json!({}));
        profile["oauthAccount"] = data["profile"].clone();
        profile["hasCompletedOnboarding"] = true.into();
        if self.snapshot().await? != *before {
            return Err(Error::Conflict);
        }
        // A rejected keychain write leaves the profile untouched.
        let installed = &data["auth"];
        check()?;
        self.set(before, Some(installed)).await?;
        check()?;
        // A successful write can already have been superseded by the CLI.
        if !self.matches_install(before, installed, check).await? {
            return Err(Error::Conflict);
        }
        let outcome = match read(&self.profile) {
            Ok(current) if current == before.profile => write(&self.profile, Some(&profile)),
            Ok(_) => Err(Error::Conflict),
            Err(error) => Err(error),
        };
        // The user may have changed both files. Roll back only the
        // credential we installed, on the same backend and lease.
        if outcome.is_err() && self.matches_install(before, installed, check).await? {
            self.set(before, before.auth.as_ref()).await?;
        }
        outcome
    }

    async fn matches_install(
        &self,
        before: &Snapshot,
        installed: &Value,
        check: impl Fn() -> Result<(), Error>,
    ) -> Result<bool, Error> {
        let (auth, keychain) = self.credentials().await?;
        check()?;
        Ok(keychain == before.keychain && auth.as_ref() == Some(installed))
    }

    async fn set(&self, before: &Snapshot, value: Option<&Value>) -> Result<(), Error> {
        if before.keychain
            && let Some((s, name)) = &self.keychain
        {
            return s.put(name, value).await;
        }
        write(&self.file(), value)
    }

    pub(super) async fn signed_in(&self, status: &Value) -> Result<Value, Error> {
        let snapshot = self.snapshot().await?;
        let mut auth = snapshot.auth.ok_or(Error::InvalidData)?;
        let mut profile = snapshot
            .profile
            .and_then(|v| v.get("oauthAccount").cloned())
            .unwrap_or_else(|| json!({}));
        if !profile.is_object() || status["loggedIn"] == false {
            return Err(Error::Conflict);
        }
        for (key, name) in [
            ("accountUuid", "accountUuid"),
            ("organizationUuid", "orgId"),
            ("emailAddress", "email"),
            ("organizationName", "orgName"),
        ] {
            let supplied = field(status, name)?;
            if supplied.is_empty() {
                continue;
            }
            let old = field(&profile, key)?;
            if !old.is_empty() && key != "organizationName" && !old.eq_ignore_ascii_case(supplied) {
                return Err(Error::Conflict);
            }
            profile[key] = supplied.into();
        }
        if field(&auth["claudeAiOauth"], "subscriptionType")?.is_empty() {
            auth["claudeAiOauth"]["subscriptionType"] = field(status, "subscriptionType")?.into();
        }
        login(auth, profile)
    }
}
