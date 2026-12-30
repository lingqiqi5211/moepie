//! The legacy map is keyed by the final workspace name. Only explicit global
//! needs a second map: an empty legacy value inherits the provider proxy.
use super::Error;
use crate::providers::{JsonFields, ProviderSettings, config::check_proxy};
use serde::de::{Deserializer, MapAccess, Visitor};
use serde_json::value::{RawValue, to_raw_value};
use std::{collections::HashSet, fmt};

const OWN: &str = "accountProxies";
const SOURCES: &str = "accountProxySources";

pub enum Choice {
    Provider,
    Global,
    Direct,
    /// The caller must resolve an ID within this provider before passing the name.
    Account(String),
    Custom(String),
}

enum Setting {
    Provider,
    Global,
    Fixed(String),
}

/// Keep private. `choice` can contain proxy credentials. Use `label` for display.
pub struct Route {
    choice: Option<String>,
    label: &'static str,
    change: Option<Setting>,
}

pub fn normalize(user: &str) -> String {
    user.trim().to_lowercase()
}

// A plain map deserializer silently accepts duplicate keys. Keep original
// spelling and raw values for every unrelated workspace, including future data.
struct Entries;
impl<'de> Visitor<'de> for Entries {
    type Value = JsonFields;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("workspace settings")
    }
    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<JsonFields, M::Error> {
        let mut entries = JsonFields::new();
        let mut seen = HashSet::new();
        while let Some((key, value)) = map.next_entry::<String, _>()? {
            if !seen.insert(normalize(&key)) {
                return Err(serde::de::Error::custom("ambiguous workspace"));
            }
            entries.insert(key, value);
        }
        Ok(entries)
    }
}

fn entries(p: &ProviderSettings, field: &str) -> Result<JsonFields, Error> {
    let Some(raw) = p.accounts.get(field).filter(|v| v.get() != "null") else {
        return Ok(JsonFields::new());
    };
    checked_entries(raw)
}

pub(crate) fn checked_entries(raw: &RawValue) -> Result<JsonFields, Error> {
    let mut de = serde_json::Deserializer::from_str(raw.get());
    de.deserialize_map(Entries).map_err(|_| Error::Proxy)
}

fn value(p: &ProviderSettings, field: &str, name: &str) -> Result<Option<String>, Error> {
    entries(p, field)?
        .into_iter()
        .find(|(k, _)| normalize(k) == name)
        .map(|(_, v)| serde_json::from_str::<String>(v.get()).map_err(|_| Error::Proxy))
        .transpose()
}

fn checked(raw: &str) -> Result<String, Error> {
    let addr = raw.trim();
    if addr.is_empty() || raw.chars().any(char::is_control) {
        return Err(Error::Proxy);
    }
    check_proxy(Some(addr)).map_err(|_| Error::Proxy)?;
    Ok(addr.to_owned())
}

fn stored(p: &ProviderSettings, user: &str) -> Result<Setting, Error> {
    let name = normalize(user);
    if name.is_empty() {
        return Err(Error::Proxy);
    }
    let own = value(p, OWN, &name)?;
    match (value(p, SOURCES, &name)?.as_deref(), own.as_deref()) {
        (Some("global"), None) => Ok(Setting::Global),
        (None, None | Some("")) => Ok(Setting::Provider),
        (None, Some(raw)) => Ok(Setting::Fixed(checked(raw)?)),
        _ => Err(Error::Proxy),
    }
}

impl Route {
    /// Also the request/renewal resolver: pass the verified workspace and no edit.
    pub fn choose(
        p: &ProviderSettings,
        user: Option<&str>,
        choice: Option<Choice>,
    ) -> Result<Self, Error> {
        let explicit = choice.is_some();
        let (setting, label) = match choice {
            None => (
                user.map(|u| stored(p, u))
                    .transpose()?
                    .unwrap_or(Setting::Provider),
                "inherited",
            ),
            Some(Choice::Global) => (Setting::Global, "global"),
            Some(Choice::Provider) => (Setting::Provider, "provider"),
            Some(Choice::Direct) => (Setting::Fixed("direct".into()), "direct"),
            Some(Choice::Account(name)) => (stored(p, &name)?, "account"),
            Some(Choice::Custom(raw)) => {
                let addr = checked(&raw)?;
                if addr == "direct" || !addr.contains("://") {
                    return Err(Error::Proxy);
                }
                (Setting::Fixed(addr), "custom")
            }
        };
        let choice = match &setting {
            Setting::Global => None,
            Setting::Provider => p
                .proxy
                .as_deref()
                .filter(|s| !s.is_empty())
                .map(checked)
                .transpose()?,
            Setting::Fixed(address) => Some(address.clone()),
        };
        Ok(Self {
            choice,
            label,
            change: explicit.then_some(setting),
        })
    }
    pub fn choice(&self) -> Option<&str> {
        self.choice.as_deref()
    }
    pub fn label(&self) -> &'static str {
        self.label
    }

    /// Call only after verifying ownership of the final name under the provider revision.
    pub fn apply(&self, p: &mut ProviderSettings, user: &str) -> Result<(), Error> {
        let Some(setting) = &self.change else {
            return Ok(());
        };
        let name = normalize(user);
        if name.is_empty() {
            return Err(Error::Proxy);
        }
        let (own, source) = match setting {
            Setting::Provider => (None, None),
            Setting::Global => (None, Some("global")),
            Setting::Fixed(raw) => (Some(raw.as_str()), None),
        };
        let mut fields = p.accounts.clone();
        for (key, update) in [(OWN, own), (SOURCES, source)] {
            let mut map = entries(p, key)?;
            let previous = map.len();
            map.retain(|k, _| normalize(k) != name);
            if let Some(v) = update {
                map.insert(name.clone(), to_raw_value(v).map_err(|_| Error::Proxy)?);
            } else if map.len() == previous {
                continue;
            }
            if map.is_empty() {
                fields.remove(key);
            } else {
                fields.insert(key.into(), to_raw_value(&map).map_err(|_| Error::Proxy)?);
            }
        }
        p.accounts = fields;
        Ok(())
    }
}
