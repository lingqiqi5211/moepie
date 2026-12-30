//! The provider generation owns routing preferences. logins.json never mirrors them.
use super::*;
use crate::providers::{JsonFields, ProviderError, ProviderFile, ProviderSettings, ProviderStore};
use serde::de::DeserializeOwned;
use serde_json::{Value, json, value::to_raw_value};
use std::{collections::HashSet, path::Path};

fn name(s: &str) -> String {
    s.split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn models(values: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    values
        .into_iter()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty() && seen.insert(v.clone()))
        .collect()
}

fn mode(s: &str) -> Option<Mode> {
    match normalized(s).as_str() {
        "proxy" => Some(Mode::Proxy),
        "acp" => Some(Mode::Acp),
        "switch" | "direct" => Some(Mode::Switch),
        _ => None,
    }
}

fn field<T: DeserializeOwned + Default>(fields: &JsonFields, key: &str) -> Result<T, Error> {
    let Some(value) = fields.get(key) else {
        return Ok(T::default());
    };
    serde_json::from_str::<Option<T>>(value.get())
        .map(Option::unwrap_or_default)
        .map_err(|_| Error::InvalidData)
}

fn map<T: DeserializeOwned>(fields: &JsonFields, key: &str) -> Result<HashMap<String, T>, Error> {
    let entries: std::collections::BTreeMap<String, Option<T>> = field(fields, key)?;
    Ok(entries
        .into_iter()
        .filter_map(|(k, v)| v.map(|value| (normalized(&k), value)))
        .collect())
}

pub(super) fn project(
    p: &ProviderSettings,
    logins: &[Login],
    aliases: &HashMap<super::AccountKey, super::copilot::legacy::Alias>,
    now: Timestamp,
) -> Result<Vec<Account>, Error> {
    super::codex::legacy::validate(p, logins)?;
    if p.id != super::copilot::ID || aliases.is_empty() {
        return apply(p, logins, now);
    }
    let mut p = p.clone();
    let mut logins = logins.to_vec();
    for login in &mut logins {
        if let Some(alias) = aliases.get(&login.key) {
            alias.qualify(&mut p).map_err(|_| Error::Conflict)?;
            login.user.clone_from(&alias.qualified);
        }
    }
    apply(&p, &logins, now)
}

pub(super) fn apply(
    p: &ProviderSettings,
    logins: &[Login],
    now: Timestamp,
) -> Result<Vec<Account>, Error> {
    let names = map::<String>(&p.accounts, "accountNames")?;
    let weights = map::<i64>(&p.accounts, "accountWeights")?;
    let lists = map::<Vec<Option<String>>>(&p.accounts, "accountModels")?;
    let modes = map::<String>(&p.accounts, "accountModes")?;
    let caps = map::<i64>(&p.billing, "accountCaps")?;
    let windows = map::<HashMap<String, Option<i64>>>(&p.billing, "accountWindowCaps")?;
    let switch = field::<bool>(&p.accounts, "switchOnly")?;
    let default = mode(&field::<String>(&p.accounts, "defaultMode")?).unwrap_or(if switch {
        Mode::Switch
    } else {
        Mode::Proxy
    });
    let mut rows = Vec::with_capacity(logins.len());
    for mut login in logins.iter().cloned() {
        login.wake(now);
        let user = normalized(&login.user);
        let label = names
            .get(&user)
            .map(|v| name(v))
            .filter(|v| !v.is_empty() && v.chars().count() <= 64)
            .unwrap_or_else(|| login.user.clone());
        let percent = caps
            .get(&user)
            .copied()
            .filter(|v| (1..=99).contains(v))
            .unwrap_or_default() as u8;
        let windows = windows
            .get(&user)
            .into_iter()
            .flatten()
            .filter_map(|(k, v)| Some((k, v.as_ref()?)))
            .filter(|(k, v)| !k.trim().is_empty() && (1..=100).contains(*v))
            .map(|(k, v)| (normalized(k), *v as u8))
            .collect();
        rows.push(Account {
            login,
            label,
            caps: Caps { percent, windows },
            weight: weights.get(&user).copied().unwrap_or(1).clamp(1, 1000) as i32,
            models: lists
                .get(&user)
                .map(|items| models(items.iter().flatten().cloned().collect()))
                .filter(|v| !v.is_empty()),
            mode: modes.get(&user).and_then(|v| mode(v)).unwrap_or(default),
        });
    }
    // 0.1.x pausedOwn is conditional on a spare being on after wakeDue.
    // Never erase the saved pause from the facts used at the next deadline.
    if !rows
        .iter()
        .any(|a| a.login.on && !a.login.active && !a.login.first)
    {
        for a in &mut rows {
            if a.login.active || a.login.first {
                a.login.paused = false;
            }
        }
    }
    Ok(rows)
}

pub(super) fn update<G>(
    root: &Path,
    (login, alias): (&Login, Option<&super::copilot::legacy::Alias>),
    setting: Setting,
    confirm: impl FnOnce() -> Result<G, Error>,
) -> Result<bool, Error> {
    let store = ProviderFile::open(&root.join("v2/providers.json")).map_err(problem)?;
    let before = store.snapshot();
    let id = &login.key.provider;
    let old = before.get(id).ok_or(Error::NotFound)?;
    let revision = old.revision();
    let mut updated = old.clone();
    if let Some(alias) = alias {
        alias.qualify(&mut updated).map_err(|_| Error::Conflict)?;
    }
    let (billing, key, value) = change(&setting)?;
    let user = normalized(alias.map_or(login.user.as_str(), |a| &a.qualified));
    let fields = if billing {
        &mut updated.billing
    } else {
        &mut updated.accounts
    };
    let mut entries: JsonFields = field(fields, key)?;
    let mut value = value;
    if let Setting::WindowCap { window, .. } = setting {
        let mut overrides = match entries.keys().find(|k| normalized(k) == user) {
            Some(key) => field::<JsonFields>(&entries, key)?,
            None => JsonFields::new(),
        };
        set(&mut overrides, &normalized(&window), value)?;
        value = if overrides.is_empty() {
            None
        } else {
            Some(to_raw_value(&overrides).map_err(|_| Error::InvalidData)?)
        };
    }
    set(&mut entries, &user, value)?;
    if entries.is_empty() {
        fields.remove(key);
    } else {
        fields.insert(
            key.into(),
            to_raw_value(&entries).map_err(|_| Error::InvalidData)?,
        );
    }
    // ProviderFile persists after its callback returns. Hold the confirmation
    // guard in this outer scope until that write has completed.
    let mut guard = None;
    let after = store.update(id, &revision, |p| {
        guard = Some(confirm());
        if matches!(guard, Some(Err(_))) {
            return Err(ProviderError::Conflict);
        }
        p.accounts = updated.accounts;
        p.billing = updated.billing;
        Ok(())
    });
    guard.transpose()?;
    let after = after.map_err(problem)?;
    Ok(after.get(id).is_some_and(|p| p.revision() != revision))
}

fn problem(e: ProviderError) -> Error {
    match e {
        ProviderError::Conflict => Error::Conflict,
        ProviderError::Busy => Error::Lock,
        ProviderError::NotFound => Error::NotFound,
        _ => Error::Write,
    }
}

fn set(entries: &mut JsonFields, key: &str, value: Option<Box<RawValue>>) -> Result<(), Error> {
    if key.is_empty() {
        return Err(Error::InvalidSetting);
    }
    entries.retain(|k, _| normalized(k) != key);
    if let Some(value) = value {
        entries.insert(key.into(), value);
    }
    Ok(())
}

type Change = (bool, &'static str, Option<Box<RawValue>>);
fn change(setting: &Setting) -> Result<Change, Error> {
    let (billing, field, value): (_, _, Option<Value>) = match setting {
        Setting::Name(v) => {
            let clean = name(v);
            if clean.chars().count() > 64 {
                return Err(Error::InvalidSetting);
            }
            (
                false,
                "accountNames",
                (!clean.is_empty()).then(|| json!(clean)),
            )
        }
        Setting::Weight(v @ 0..=1000) => (false, "accountWeights", (*v > 1).then(|| json!(v))),
        Setting::Cap(v @ 0..=99) => (true, "accountCaps", (*v > 0).then(|| json!(v))),
        Setting::WindowCap {
            percent: v @ 0..=100,
            ..
        } => (true, "accountWindowCaps", (*v > 0).then(|| json!(v))),
        Setting::Models(v) => {
            let list = models(v.clone());
            (
                false,
                "accountModels",
                (!list.is_empty()).then(|| json!(list)),
            )
        }
        Setting::Mode(v) => (
            false,
            "accountModes",
            v.map(|m| {
                json!(match m {
                    Mode::Proxy => "proxy",
                    Mode::Switch => "switch",
                    Mode::Acp => "acp",
                })
            }),
        ),
        _ => return Err(Error::InvalidSetting),
    };
    Ok((
        billing,
        field,
        value
            .as_ref()
            .map(to_raw_value)
            .transpose()
            .map_err(|_| Error::InvalidData)?,
    ))
}
