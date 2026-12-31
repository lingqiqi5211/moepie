//! No scheduler. Each read has an owner and a sequence, so a reply or a
//! handover during a slow CLI call supersedes that call, even on a fixed clock.
use super::super::{Discovery, SavedLogin, Snapshot};
use super::{
    AccountKey, Claude, Purpose, Run,
    identity::{identity, lapsed, record},
    usage::{self, UsageError, Window},
};
use crate::{
    allowance,
    clock::{TimeZone, Timestamp},
};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

#[derive(Clone)]
pub struct Reading {
    pub sampled: Timestamp,
    pub windows: Vec<Window>,
    pub partial: bool,
    pub kept: bool,
}

impl Reading {
    pub fn allowance(&self, now: Timestamp) -> allowance::Allowance {
        allowance::Allowance::from_windows(
            self.windows
                .iter()
                .map(|w| allowance::Window {
                    limit: allowance::Limit {
                        name: w.name.clone(),
                        span: w.span,
                        used: w.used,
                        model: w.model.clone(),
                        resets: w.resets_at,
                        partial: self.partial,
                        ..Default::default()
                    },
                    text: w.display.is_some(),
                    ..Default::default()
                })
                .collect(),
            now,
        )
    }
    fn switching_windows(&self, now: Timestamp) -> impl Iterator<Item = &Window> {
        self.windows
            .iter()
            .filter(move |w| w.model.is_empty() && w.resets_at.is_none_or(|t| t > now))
    }

    /// A live account-wide window at the switch threshold, including Extra usage.
    pub fn switch_used_past(&self, share: f64, now: Timestamp) -> bool {
        self.switching_windows(now).any(|w| w.used >= share)
    }

    /// Room below the configured share or lower per-window cap, in percentage points.
    pub fn switch_room_left(
        &self,
        share: f64,
        now: Timestamp,
        cap: impl Fn(&str) -> Option<f64>,
    ) -> f64 {
        self.switching_windows(now).fold(share, |room, w| {
            let line = cap(&w.name)
                .filter(|&c| c > 0.)
                .map_or(share, |c| share.min(c));
            room.min(line - w.used)
        })
    }

    pub fn elapsed(mut self, now: Timestamp) -> Self {
        for window in &mut self.windows {
            window.elapsed(self.sampled, now);
        }
        self
    }
}

pub struct Limit<'a> {
    pub kind: &'a str,
    /// Fraction as supplied by Claude Code's rate_limit_event.
    pub used: f64,
    pub resets: Option<Timestamp>,
}
impl Limit<'_> {
    fn window(&self) -> Option<Window> {
        let (model, hours) = match self.kind {
            "five_hour" => ("", 5),
            "seven_day" => ("", 168),
            "seven_day_opus" => ("Opus", 168),
            "seven_day_sonnet" => ("Sonnet", 168),
            "seven_day_overage_included" => ("Fable", 168),
            _ => return None,
        };
        let used = self.used * 100.;
        if !used.is_finite() || used < 0. {
            return None;
        }
        Some(Window::new(
            model,
            Duration::from_secs(hours * 3600),
            used,
            self.resets,
        ))
    }
}

/// Captured from the exact login records used to build an account snapshot.
/// A stable slot ID alone cannot distinguish a replacement organization.
#[derive(Default, PartialEq)]
pub struct Owners(HashMap<AccountKey, String>);

impl Owners {
    pub(in crate::accounts) fn new(rows: &[SavedLogin]) -> Self {
        Self(
            rows.iter()
                .filter(|row| !row.hidden)
                .filter_map(|row| {
                    let data = record(row).ok()?;
                    if lapsed(&data) {
                        return None;
                    }
                    Some((row.login.key.clone(), identity(&data).ok()?))
                })
                .collect(),
        )
    }
}

/// Read-only access to live samples. No access to the login store or the CLI.
pub struct Usage(Arc<Cache>);

impl Usage {
    pub fn readings(&self, snapshot: &Snapshot) -> Vec<(AccountKey, Reading)> {
        let Some(rows) = snapshot.accounts.get(super::ID) else {
            return Vec::new();
        };
        if !matches!(
            snapshot.discovery,
            Discovery::Enabled | Discovery::Recovered
        ) {
            return Vec::new();
        }
        let entries = self.0.entries();
        rows.iter()
            .filter_map(|row| {
                let key = &row.login.key;
                let owner = snapshot.claude_owners.0.get(key)?;
                let reading = entries.get(key)?.for_owner(owner)?;
                Some((key.clone(), reading))
            })
            .collect()
    }
}

struct Entry {
    owner: String,
    generation: u64,
    reading: Option<Reading>,
    heard: Option<Timestamp>,
}
impl Entry {
    fn for_owner(&self, owner: &str) -> Option<Reading> {
        if self.owner != owner {
            return None;
        }
        self.reading.clone()
    }
}

#[derive(Default)]
pub(super) struct Cache(Mutex<HashMap<AccountKey, Entry>>);
impl Cache {
    fn entries(&self) -> MutexGuard<'_, HashMap<AccountKey, Entry>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
    fn update<T>(&self, key: &AccountKey, owner: &str, f: impl FnOnce(&mut Entry) -> T) -> T {
        let mut entries = self.entries();
        let entry = entries.entry(key.clone()).or_insert_with(|| Entry {
            owner: owner.into(),
            generation: 0,
            reading: None,
            heard: None,
        });
        if entry.owner != owner {
            entry.reading = None;
            entry.heard = None;
            entry.owner = owner.into();
        }
        entry.generation += 1;
        f(entry)
    }
}

impl Claude {
    #[doc(hidden)]
    pub fn cached_usage(&self) -> Usage {
        Usage(self.cache.clone())
    }

    pub fn invalidate(&self, key: &AccountKey) {
        if let Some(entry) = self.cache.entries().get_mut(key) {
            entry.generation += 1;
            entry.reading = None;
            entry.heard = None;
        }
    }
    pub fn kept(&self, key: &AccountKey) -> Option<Reading> {
        let row = self.visible(key).ok()?;
        let data = record(&row).ok()?;
        if lapsed(&data) {
            return None;
        }
        let owner = identity(&data).ok()?;
        self.cache.entries().get(key)?.for_owner(&owner)
    }

    pub async fn read_usage<F, Fut>(
        &self,
        key: &AccountKey,
        zone: &TimeZone,
        execute: F,
    ) -> Result<Reading, UsageError>
    where
        F: FnOnce(Run) -> Fut,
        Fut: Future<Output = (Run, Result<String, UsageError>)>,
    {
        let run = self
            .prepare_run(key, Purpose::Usage)
            .await
            .map_err(|_| UsageError::Invalid)?;
        let owner = run.owner.clone();
        let sampled = self.clock.now();
        let generation = self.cache.update(key, &owner, |e| e.generation);
        let (run, result) = execute(run).await;
        if run.key != *key || run.owner != owner {
            return Err(UsageError::Invalid);
        }
        let result = result.and_then(|s| usage::parse(&s, sampled, zone));
        let finished = run.finish_with_owner(false).await;
        let mut entries = self.cache.entries();
        let e = entries
            .get_mut(key)
            .filter(|e| e.owner == owner && e.generation == generation)
            .ok_or(UsageError::Invalid)?;
        if matches!(result, Err(UsageError::Denied)) {
            e.reading = None;
            e.heard = None;
            return Err(UsageError::Denied);
        }
        let saved_owner = finished.map_err(|_| UsageError::Invalid)?;
        if e.owner != saved_owner {
            // The finished run verified and committed the credential this
            // result belongs to. Earlier readings cannot follow that change.
            e.owner = saved_owner;
            e.reading = None;
            e.heard = None;
        }
        match result {
            Ok(windows) => {
                let reading = Reading {
                    sampled,
                    windows,
                    partial: false,
                    kept: false,
                };
                e.reading = Some(reading.clone());
                Ok(reading)
            }
            Err(error)
                if error == UsageError::Temporary
                    || e.heard
                        .is_some_and(|at| at.as_second() + 3600 > sampled.as_second()) =>
            {
                e.reading
                    .clone()
                    .map(|mut reading| {
                        reading.kept = true;
                        reading
                    })
                    .ok_or(error)
            }
            Err(e) => Err(e),
        }
    }
}

impl Run {
    pub(super) fn follow_observed_owner(&self, saved_owner: &str) {
        let mut entries = self.host.cache.entries();
        let observed = *self.observed.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(entry) = entries.get_mut(&self.key)
            && entry.owner == self.owner
            && observed == Some(entry.generation)
        {
            entry.owner = saved_owner.to_owned();
            entry.generation += 1;
        }
    }

    pub fn observe_limits(&self, limits: &[Limit<'_>]) -> Result<(), super::Error> {
        self.mark.check()?;
        let current = record(&self.host.visible(&self.key)?)?;
        if identity(&current)? != self.owner
            || lapsed(&current)
            || super::version(&current["auth"])? != self.credential
        {
            return Err(super::Error::Conflict);
        }
        let heard: Vec<_> = limits.iter().filter_map(Limit::window).collect();
        if heard.is_empty() {
            return Ok(());
        }
        let sampled = self.host.clock.now();
        self.host.cache.update(&self.key, &self.owner, |e| {
            *self.observed.lock().unwrap_or_else(PoisonError::into_inner) = Some(e.generation);
            let mut windows = e.reading.take().map(|r| r.windows).unwrap_or_default();
            for window in heard {
                windows.retain(|w| w.name != window.name);
                windows.push(window);
            }
            windows.sort_by_key(|w| match w.name.as_str() {
                "5 hours" => 0,
                "7 days" => 1,
                "7 days · Opus" => 2,
                "7 days · Sonnet" => 3,
                "7 days · Fable" => 4,
                _ => 5,
            });
            e.heard = Some(sampled);
            e.reading = Some(Reading {
                sampled,
                windows,
                partial: true,
                kept: false,
            });
        });
        Ok(())
    }
}
