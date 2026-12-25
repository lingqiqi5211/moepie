//! Rebuildable snapshots. Load once into the gateway owner. Only a real change triggers a write.
use super::{backoff::CREDIT, body::safe, table::KEEP, timing::DAY, *};
use crate::fs_store::{self, Access};
use serde_json::{Value, json};
use std::{collections::BTreeMap, io, path::Path};

fn read(path: &Path) -> io::Result<BTreeMap<String, Value>> {
    Ok(fs_store::read(path)?
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default())
}
fn write(path: &Path, snapshot: &impl serde::Serialize) -> io::Result<()> {
    let data = serde_json::to_vec(snapshot)?;
    fs_store::write_atomic(path, &data, Access::Private)
}
fn string(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}
impl Rest {
    pub(super) fn kept(&self) -> bool {
        matches!((self.reason, self.by), (Reason::Restricted, By::Disabled))
            || self.reason == Reason::Credit && self.by == By::Credit && self.failures > 0
    }
    fn saved(&self) -> Value {
        let disabled = self.by == By::Disabled;
        let mut v = json!({"key":self.key,"status":self.status,"until":self.until.to_string(),"why":if disabled{"restricted"}else{"credit"},"by":if disabled{"disabled"}else{"credit"}});
        if disabled {
            v["vendor"] = json!("Google");
        } else {
            v["failures"] = json!(self.failures);
            if self.first {
                v["first"] = json!(true)
            }
            if let Some(t) = self.ask_at {
                v["askAt"] = json!(t.to_string())
            }
        }
        for (k, s) in [
            ("model", self.model.as_str()),
            ("agent", &self.agent),
            ("user", &self.user),
            ("error", &self.message),
            ("said", &self.message),
        ] {
            if !s.is_empty() {
                v[k] = json!(s)
            }
        }
        v
    }
    fn restore(
        key: &str,
        v: &Value,
        now: Timestamp,
        known: &impl Fn(&str) -> bool,
    ) -> Option<Self> {
        let until: Timestamp = v["until"].as_str()?.parse().ok()?;
        let status = v["status"].as_u64()?.try_into().ok()?;
        let (base, model) = key.split_once('/').unwrap_or((key, ""));
        if base.is_empty() {
            return None;
        }
        let t = Target {
            key,
            agent: string(&v["agent"]),
            user: string(&v["user"]),
            ..Default::default()
        };
        let mut r = Self::new(t, status, Reason::Credit, now);
        match (string(&v["why"]), string(&v["by"])) {
            ("restricted", "disabled") if until > now => {
                r.reason = Reason::Restricted;
                r.by = By::Disabled;
                r.until = until.min(now.after(DAY * 30));
            }
            ("credit", "credit") if until.after(KEEP) >= now && known(base) => {
                r.by = By::Credit;
                r.failures = v["failures"]
                    .as_u64()
                    .filter(|n| *n > 0)?
                    .min(CREDIT.len() as u64) as u32;
                r.until = until.min(now.after(DAY * 7));
                r.first = v["first"] == true;
                r.ask_at = string(&v["askAt"]).parse().ok();
            }
            _ => return None,
        }
        r.message = safe(v["said"].as_str().unwrap_or_else(|| string(&v["error"])));
        r.model = model.into();
        Some(r)
    }
}
impl RestTable {
    /// `known` checks the stable provider or provider#key-id against a valid snapshot.
    pub fn load(
        &mut self,
        dir: &Path,
        known: impl Fn(&str) -> bool,
        now: Timestamp,
    ) -> io::Result<()> {
        let mut restored = Vec::new();
        for (key, v) in read(&dir.join("rests.json"))? {
            if !self.entries.contains_key(&key)
                && let Some(r) = Rest::restore(&key, &v, now, &known)
            {
                restored.push(r);
            }
        }
        if self.entries.len() + restored.len() > table::MOST {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "too many durable rests",
            ));
        }
        for r in restored {
            self.insert(r);
        }
        Ok(())
    }
    /// Copy durable changes under the lock, then write them after releasing it.
    pub fn take_unsaved(&mut self, now: Timestamp) -> Option<RestFile> {
        std::mem::take(&mut self.dirty).then(|| {
            RestFile(
                self.entries
                    .iter()
                    .filter(|(_, r)| r.kept() && now <= r.until.after(KEEP))
                    .map(|(k, r)| (k.clone(), r.saved()))
                    .collect(),
            )
        })
    }
    /// A write failed. The next `take_unsaved` copies everything again.
    pub fn save_failed(&mut self) {
        self.dirty = true;
    }
}
/// The whole of `rests.json`. Write copies in the order they were taken.
#[must_use]
pub struct RestFile(BTreeMap<String, Value>);
impl RestFile {
    pub fn write(self, dir: &Path) -> io::Result<()> {
        write(&dir.join("rests.json"), &self.0)
    }
}
type Times = BTreeMap<String, Timestamp>;
fn merge(times: &mut Times, more: Times, now: Timestamp) {
    for (id, t) in more {
        times
            .entry(id)
            .and_modify(|old| *old = (*old).max(t))
            .or_insert(t);
    }
    times.retain(|_, t| now <= t.after(DAY * 30));
}
fn read_served(dir: &Path) -> io::Result<Times> {
    Ok(read(&dir.join("served.json"))?
        .into_iter()
        .filter_map(|(id, v)| Some((id, string(&v).parse().ok()?)))
        .collect())
}
/// Last successful service by stable account or key. Call `take_due` at `due`
/// and at shutdown. IDs unused for 30 days leave with each batch, so neither
/// map outgrows the accounts and keys in use.
#[derive(Default)]
pub struct Served {
    times: Times,
    last: BTreeMap<String, String>,
    due: Option<Timestamp>,
}
impl Served {
    pub fn id(provider: &str, user: &str, key_id: &str) -> String {
        if !user.is_empty() {
            format!("{provider}@{}", user.to_lowercase())
        } else if !key_id.is_empty() {
            format!("{provider}#{key_id}")
        } else {
            provider.into()
        }
    }
    pub fn due(&self) -> Option<Timestamp> {
        self.due
    }
    pub fn note(&mut self, id: &str, at: Timestamp, now: Timestamp) -> bool {
        if self.times.get(id).is_some_and(|t| *t > at) {
            return false;
        }
        self.times.insert(id.into(), at);
        self.due.get_or_insert(now.after(Duration::from_secs(2)));
        let provider = id.split(['@', '#']).next().unwrap_or(id);
        self.last.insert(provider.into(), id.into()).as_deref() != Some(id)
    }
    pub fn last(&self, id: &str, now: Timestamp) -> Option<Timestamp> {
        self.times
            .get(id)
            .copied()
            .filter(|t| now <= t.after(DAY * 30))
    }
    pub fn latest(&self, provider: &str, now: Timestamp) -> Option<Timestamp> {
        self.times
            .keys()
            .filter(|id| id.split(['@', '#']).next() == Some(provider))
            .filter_map(|k| self.last(k, now))
            .max()
    }
    pub fn load(&mut self, dir: &Path, now: Timestamp) -> io::Result<()> {
        merge(&mut self.times, read_served(dir)?, now);
        Ok(())
    }
    /// Copy the noted times under the lock, then write them after releasing it.
    pub fn take_due(&mut self, now: Timestamp) -> Option<ServedFile> {
        self.due.take()?;
        merge(&mut self.times, Times::new(), now);
        self.last.retain(|_, id| self.times.contains_key(id));
        Some(ServedFile(self.times.clone()))
    }
    /// A write failed. Try the whole batch again shortly.
    pub fn save_failed(&mut self, now: Timestamp) {
        self.due.get_or_insert(now.after(Duration::from_secs(2)));
    }
}
/// Times to merge into `served.json`, which another gateway may also write.
#[must_use]
pub struct ServedFile(Times);
impl ServedFile {
    pub fn write(self, dir: &Path, now: Timestamp) -> io::Result<()> {
        let mut times = read_served(dir)?;
        merge(&mut times, self.0, now);
        let out: BTreeMap<_, _> = times.iter().map(|(k, t)| (k, t.to_string())).collect();
        write(&dir.join("served.json"), &out)
    }
}
