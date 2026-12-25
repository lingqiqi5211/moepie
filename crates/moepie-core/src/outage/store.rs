//! Rebuildable snapshots. Load once into the gateway owner. Only a real change triggers a write.
use super::{backoff::CREDIT, body::safe, timing::DAY, *};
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
            ("credit", "credit") if until.after(DAY * 35) >= now && known(base) => {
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
        for (key, v) in read(&dir.join("rests.json"))? {
            if let Some(r) = Rest::restore(&key, &v, now, &known) {
                self.entries.entry(key).or_insert(r);
            }
        }
        Ok(())
    }
    /// Call after durable changes, on the single writer. A failed write stays pending.
    pub fn save(&mut self, dir: &Path, now: Timestamp) -> io::Result<()> {
        if self.dirty {
            let out: BTreeMap<_, _> = self
                .entries
                .iter()
                .filter(|(_, r)| r.kept() && now <= r.until.after(DAY * 35))
                .map(|(k, r)| (k, r.saved()))
                .collect();
            write(&dir.join("rests.json"), &out)?;
            self.dirty = false;
        }
        Ok(())
    }
}
/// Last successful service by stable account or key. Schedule `flush` at `due`
/// and flush any pending batch at shutdown. No timer or file IO in `note`.
#[derive(Default)]
pub struct Served {
    times: BTreeMap<String, Timestamp>,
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
        for (id, v) in read(&dir.join("served.json"))? {
            if let Ok(t) = string(&v).parse::<Timestamp>() {
                self.times
                    .entry(id)
                    .and_modify(|old| *old = (*old).max(t))
                    .or_insert(t);
            }
        }
        self.times.retain(|_, t| now <= t.after(DAY * 30));
        Ok(())
    }
    pub fn flush(&mut self, dir: &Path, now: Timestamp) -> io::Result<()> {
        if self.due.is_some() {
            self.load(dir, now)?;
            let out: BTreeMap<_, _> = self.times.iter().map(|(k, t)| (k, t.to_string())).collect();
            write(&dir.join("served.json"), &out)?;
            self.due = None;
        }
        Ok(())
    }
}
