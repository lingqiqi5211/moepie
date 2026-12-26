//! Ownership changes are time-dependent. Preserve original provider names in
//! the ledger for pricing, and resolve display names through the 6b view.
use super::{Error, Result, engine, locate};
use crate::{
    providers::{ProviderSet, presets},
    usage::UsageNames,
};
use jiff::Timestamp;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

/// These thirteen retired built-ins kept their IDs when their plugins took
/// over. All other built-ins still reserve a name against plugins.
const RETIRED: [&str; 13] = [
    "commandcode-plan",
    "cursor",
    "devin",
    "factory",
    "grok",
    "kiro",
    "mimo-app",
    "qoder",
    "qoder-cn",
    "workbuddy",
    "workbuddy-ai",
    "zcode",
    "zed",
];
const BUILTINS: [&str; 6] = [
    "antigravity",
    "claude",
    "codex",
    "copilot",
    "gemini",
    "chatgpt-api",
];

pub(crate) fn reserved(id: &str) -> bool {
    BUILTINS.contains(&id) || RETIRED.contains(&id)
}

#[derive(Default, Serialize, Deserialize)]
pub struct Attribution {
    current: BTreeMap<String, String>,
    until: BTreeMap<String, Vec<(String, String)>>,
    merged: BTreeMap<String, String>,
}
#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Deleted {
    id: String,
    at: String,
    was: Option<Vec<String>>,
    gave: Option<Vec<Gave>>,
    into: String,
    merged_at: Option<String>,
}
#[derive(Deserialize)]
struct Gave {
    id: String,
    until: String,
}

/// An entry of `plugins.json` or `plugin-providers.json`.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Plugin {
    id: String,
    spec: String,
    off: bool,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct Plugins {
    plugins: Vec<Plugin>,
}

/// Plugin lists use a last-good backup for invalid JSON. The provider cache
/// has no such fallback. Missing files and links name no plugin.
fn listed<T: DeserializeOwned + Default>(root: &Path, name: &str) -> T {
    let path = root.join(name);
    if !locate::exists(&path).unwrap_or(false) {
        return T::default();
    }
    let Some(bytes) = fs::read(path).ok() else {
        return T::default();
    };
    // lastgood.JSON ignores a BOM for validation, but plugin.Load passes
    // the original bytes to Go's decoder. A valid BOM file uses no backup.
    let payload = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
    if name == "plugins.json" && serde_json::from_slice::<serde::de::IgnoredAny>(payload).is_err() {
        return listed(root, "plugins.json.bak");
    }
    serde_json::from_slice(&bytes).unwrap_or_default()
}

/// IDs that belong to a sign-in, as `subscriptionID` in 0.1.17. `own` are the
/// providers with an address, which keep their ID when a plugin has the same.
pub(super) fn subscriptions(root: &Path, own: &BTreeSet<String>) -> BTreeSet<String> {
    let on: BTreeSet<String> = listed::<Plugins>(root, "plugins.json")
        .plugins
        .into_iter()
        .filter(|p| !p.off)
        .map(|p| p.spec)
        .collect();
    let mut ids: BTreeSet<_> = BUILTINS
        .into_iter()
        .chain(RETIRED)
        .map(str::to_owned)
        .collect();
    for p in listed::<Vec<Plugin>>(root, "plugin-providers.json") {
        if !on.contains(&p.spec) || RETIRED.contains(&p.id.as_str()) {
            continue;
        }
        let taken = BUILTINS.contains(&p.id.as_str())
            || matches!(p.id.as_str(), "magpie" | "auto" | "group")
            || presets().get(&p.id).is_some()
            || own.contains(&p.id);
        ids.insert(if taken {
            format!("{}-plugin", p.id)
        } else {
            p.id
        });
    }
    ids
}

fn time(s: &str) -> Result<Timestamp> {
    s.parse().map_err(|_| Error::Config("providers.json"))
}
impl Attribution {
    pub fn open(v2: &Path) -> Result<Self> {
        locate::validate(v2)?;
        engine::load(&v2.join("attribution.json"))
    }
    pub fn owner<'a>(&'a self, id: &'a str, at: Timestamp) -> &'a str {
        if let Some(aliases) = self.until.get(id) {
            for (end, owner) in aliases {
                if time(end).is_ok_and(|end| at < end) {
                    return owner;
                }
            }
        }
        self.current.get(id).map(String::as_str).unwrap_or(id)
    }
    fn give(&mut self, id: String, end: &str, owner: &str) -> Result<()> {
        time(end)?;
        self.until
            .entry(id)
            .or_default()
            .push((end.to_owned(), owner.to_owned()));
        Ok(())
    }
    pub(super) fn build(
        set: &ProviderSet,
        deleted: Option<&serde_json::value::RawValue>,
        subscriptions: &BTreeSet<String>,
    ) -> Result<Self> {
        let mut a = Self::default();
        let ids: BTreeSet<_> = set.providers.iter().map(|p| p.id.as_str()).collect();
        let past: Vec<Deleted> = deleted
            .map(|raw| serde_json::from_str(raw.get()))
            .transpose()
            .map_err(|_| Error::Config("providers.json"))?
            .unwrap_or_default();
        for (index, d) in past.iter().enumerate() {
            let mut owner = d.id.clone();
            if ids.contains(d.id.as_str())
                || past[index + 1..].iter().any(|later| {
                    later.id == d.id || later.was.as_ref().is_some_and(|w| w.contains(&d.id))
                })
            {
                owner = format!("{}~{}", d.id, time(&d.at)?.strftime("%Y%m%dT%H%M%S"));
                a.give(d.id.clone(), &d.at, &owner)?;
            }
            if !d.into.is_empty() {
                let merged = d
                    .merged_at
                    .as_deref()
                    .map(time)
                    .transpose()?
                    .unwrap_or(Timestamp::MIN);
                if !past
                    .iter()
                    .any(|x| x.id == d.into && time(&x.at).is_ok_and(|at| at > merged))
                {
                    a.merged.insert(owner.clone(), d.into.clone());
                }
            }
            for w in d.was.iter().flatten() {
                // A provider once had it, but the calls are the sign-in's.
                if !subscriptions.contains(w) {
                    a.give(w.clone(), &d.at, &owner)?;
                }
            }
            for g in d.gave.iter().flatten() {
                a.give(g.id.clone(), &g.until, &owner)?;
            }
        }
        for p in &set.providers {
            if let Some(raw) = p.history.get("was") {
                for w in serde_json::from_str::<Vec<String>>(raw.get())
                    .map_err(|_| Error::Config("providers.json"))?
                {
                    if !ids.contains(w.as_str()) && !subscriptions.contains(&w) {
                        a.current.insert(w, p.id.clone());
                    }
                }
            }
            if let Some(raw) = p.history.get("gave") {
                for g in serde_json::from_str::<Vec<Gave>>(raw.get())
                    .map_err(|_| Error::Config("providers.json"))?
                {
                    a.give(g.id, &g.until, &p.id)?;
                }
            }
        }
        for list in a.until.values_mut() {
            list.sort_by_key(|(end, _)| time(end).ok());
        }
        Ok(a)
    }
}
impl UsageNames for Attribution {
    fn provider<'a>(&'a self, id: &'a str, at: Timestamp) -> &'a str {
        let owner = self.owner(id, at);
        self.merged.get(owner).map(String::as_str).unwrap_or(owner)
    }
}
