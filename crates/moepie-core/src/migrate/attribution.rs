//! Ownership changes are time-dependent. Preserve original provider names in
//! the ledger for pricing, and resolve display names through the 6b view.
use super::{Error, Result, engine, locate};
use crate::{providers::ProviderSet, usage::UsageNames};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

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

fn time(s: &str) -> Result<Timestamp> {
    s.parse().map_err(|_| Error::Config)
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
    ) -> Result<Self> {
        let mut a = Self::default();
        let ids: BTreeSet<_> = set.providers.iter().map(|p| p.id.as_str()).collect();
        let past: Vec<Deleted> = deleted
            .map(|raw| serde_json::from_str(raw.get()))
            .transpose()
            .map_err(|_| Error::Config)?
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
                a.give(w.clone(), &d.at, &owner)?;
            }
            for g in d.gave.iter().flatten() {
                a.give(g.id.clone(), &g.until, &owner)?;
            }
        }
        for p in &set.providers {
            if let Some(raw) = p.history.get("was") {
                for w in
                    serde_json::from_str::<Vec<String>>(raw.get()).map_err(|_| Error::Config)?
                {
                    if !ids.contains(w.as_str()) {
                        a.current.insert(w, p.id.clone());
                    }
                }
            }
            if let Some(raw) = p.history.get("gave") {
                for g in serde_json::from_str::<Vec<Gave>>(raw.get()).map_err(|_| Error::Config)? {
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
