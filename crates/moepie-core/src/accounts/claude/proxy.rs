//! Only saved HTTP(S) choices can be carried over to standalone Claude Code.
//! The child bridge, process environment and global proxy are never inputs.
use super::{Claude, Error, ID, eligible, identity::identity};
use crate::{
    fs_store::{self, Access, FileLock},
    logins::proxy::Route,
    providers::ProviderSet,
};
use serde_json::Value;
use std::{collections::BTreeMap, fs, path::Path, time::Duration};
use url::Url;

mod jsonc;
const KEYS: [&str; 3] = ["HTTP_PROXY", "HTTPS_PROXY", "NO_PROXY"];
const LOCAL: &str = "localhost,127.0.0.1,::1";
type Values = BTreeMap<String, String>;

fn desired(providers: Option<&[u8]>, user: Option<&str>) -> Result<Option<String>, Error> {
    let (Some(bytes), Some(user)) = (providers, user) else {
        return Ok(None);
    };
    let set = ProviderSet::parse(bytes).map_err(|_| Error::InvalidData)?;
    let Some(p) = set.get(ID).filter(|_| eligible(&set)) else {
        return Ok(None);
    };
    let Some(raw) = p.accounts.get("accountProxies") else {
        return Ok(None);
    };
    let entries: Values = serde_json::from_str(raw.get()).map_err(|_| Error::InvalidData)?;
    if entries.is_empty() {
        return Ok(None);
    }
    let route = Route::choose(p, Some(user), None).map_err(|_| Error::InvalidData)?;
    let Some(value) = route.choice().filter(|v| *v != "direct") else {
        return Ok(None);
    };
    let address = if value.contains("://") {
        value.to_owned()
    } else {
        format!("http://{value}")
    };
    let url = Url::parse(&address).map_err(|_| Error::InvalidData)?;
    if !matches!(url.scheme(), "http" | "https") {
        return Ok(None);
    }
    Ok(Some(address))
}

fn plan(env: &BTreeMap<String, Value>, previous: &Values, desired: Option<&str>) -> Values {
    let ours = |key: &str| {
        previous
            .get(key)
            .is_some_and(|v| !v.is_empty() && env.get(key).and_then(Value::as_str) == Some(v))
    };
    let user_has = |key: &str| {
        env.keys()
            .any(|name| name.eq_ignore_ascii_case(key) && !ours(name))
    };
    let mut next = Values::new();
    if let Some(address) = desired
        && !user_has(KEYS[0])
        && !user_has(KEYS[1])
    {
        for key in &KEYS[..2] {
            next.insert((*key).into(), address.into());
        }
        if !user_has(KEYS[2]) {
            next.insert(KEYS[2].into(), LOCAL.into());
        }
    }
    next
}

fn read(path: &Path) -> Result<Option<Vec<u8>>, Error> {
    fs_store::read(path).map_err(|_| Error::Read)
}

fn replace(path: &Path, before: Option<&[u8]>, after: Option<&[u8]>) -> Result<(), Error> {
    if read(path)?.as_deref() != before {
        return Err(Error::Conflict);
    }
    if before == after {
        return Ok(());
    }
    match after {
        Some(bytes) => fs_store::write_atomic(path, bytes, Access::Private),
        None => fs::remove_file(path),
    }
    .map_err(|_| Error::Write)
}

impl Claude {
    pub(super) async fn sync_proxy(
        &self,
        account: Option<(&str, &str)>,
        gate: &super::locks::Gate,
    ) {
        if self.update_proxy(account, gate).await.is_err() {
            use std::io::Write;
            let _ = std::io::stderr()
                .write_all(b"Warning: could not update Claude Code proxy settings.\n");
        }
    }

    async fn update_proxy(
        &self,
        account: Option<(&str, &str)>,
        gate: &super::locks::Gate,
    ) -> Result<(), Error> {
        gate.check()?;
        let root = self.library.sign_in_root();
        let providers = root.join("v2/providers.json");
        let record = root.join("claude-proxy-env.json");
        let settings = self.home.dir.join("settings.json");
        let source = read(&providers)?;
        let want = desired(source.as_deref(), account.map(|(_, user)| user))?;
        if want.is_none() && read(&record)?.is_none() {
            return Ok(());
        }
        let lock = FileLock::take(&root.join("claude-proxy-env.lock"), Duration::ZERO)
            .map_err(|_| Error::Lock)?;
        if !lock.cross_process() {
            return Err(Error::Lock);
        }
        let old = read(&record)?;
        let previous: Values = match old.as_deref() {
            None => Values::new(),
            Some(bytes) => jsonc::ownership(bytes)?,
        };
        if previous
            .iter()
            .any(|(k, v)| !KEYS.contains(&k.as_str()) || v.is_empty())
        {
            return Err(Error::InvalidData);
        }
        let original = read(&settings)?;
        let mut next = Values::new();
        let updated = jsonc::patch(original.as_deref().unwrap_or(b"{}\n"), |env| {
            next = plan(env, &previous, want.as_deref());
            let mut changes = BTreeMap::new();
            for key in KEYS {
                let existing = env.get(key).and_then(Value::as_str);
                if let Some(value) = next.get(key) {
                    if Some(value.as_str()) != existing {
                        changes.insert(key.into(), Some(value.clone()));
                    }
                } else if existing.is_some() && existing == previous.get(key).map(String::as_str) {
                    changes.insert(key.into(), None);
                }
            }
            Ok(changes)
        })?;
        let current = self.home.snapshot().await?.current()?;
        gate.check()?;
        if current.as_ref().map(identity).transpose()?.as_deref() != account.map(|(id, _)| id)
            || read(&providers)? != source
            || read(&settings)? != original
            || read(&record)? != old
        {
            return Err(Error::Conflict);
        }
        let changed = original.as_deref().unwrap_or(b"{}\n") != updated;
        if next.is_empty() {
            if changed {
                replace(&settings, original.as_deref(), Some(&updated))?;
            }
            return replace(&record, old.as_deref(), None);
        }
        let mut encoded = serde_json::to_vec_pretty(&next).map_err(|_| Error::Write)?;
        encoded.push(b'\n');
        replace(&record, old.as_deref(), Some(&encoded))?;
        if changed && let Err(error) = replace(&settings, original.as_deref(), Some(&updated)) {
            replace(&record, Some(&encoded), old.as_deref())?;
            return Err(error);
        }
        Ok(())
    }
}
