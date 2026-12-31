use crate::{accounts::AccountKey, clock::Timestamp};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::Notify;

type Key = (String, String);
#[derive(Default)]
struct Claims {
    generation: u64,
    values: BTreeMap<Key, Entry>,
}
struct Entry {
    at: Timestamp,
    in_progress: bool,
    empty: bool,
    retry: Option<Arc<Notify>>,
}

#[derive(Default)]
pub(super) struct Gate(Arc<Mutex<Claims>>);
pub struct KeyClaim {
    claims: Arc<Mutex<Claims>>,
    generation: u64,
    name: Key,
    active: bool,
}

pub enum StaleKey {
    Read(KeyClaim),
    Wait(KeyClaim, Arc<Notify>),
}
impl StaleKey {
    pub async fn ready(self, now: Timestamp) -> Option<KeyClaim> {
        match self {
            Self::Read(claim) => Some(claim),
            Self::Wait(mut claim, done) => {
                done.notified().await;
                claim.resume(&done, now).then_some(claim)
            }
        }
    }
}

impl Gate {
    fn target(&self, (generation, seat, tag): (u64, &AccountKey, &str)) -> KeyClaim {
        KeyClaim {
            claims: self.0.clone(),
            generation,
            name: (format!("{}/{tag}", seat.provider), seat.id.clone()),
            active: false,
        }
    }

    pub(super) fn claim(
        &self,
        target: (u64, &AccountKey, &str),
        now: Timestamp,
        (ttl, allowance): (Duration, bool),
    ) -> Option<KeyClaim> {
        let mut claim = self.target(target);
        let mut claims = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if !claims.use_generation(claim.generation) {
            return None;
        }
        if claims.values.get(&claim.name).is_some_and(|entry| {
            let ttl = if allowance && entry.empty && !ttl.is_zero() {
                Duration::from_secs(1800)
            } else {
                ttl
            };
            entry.in_progress
                || entry.retry.is_some()
                || entry.at.checked_add(ttl).is_ok_and(|at| at > now)
        }) {
            return None;
        }
        claims.begin(&claim.name, now);
        claim.active = true;
        drop(claims);
        Some(claim)
    }

    pub(super) fn stale(
        &self,
        target: (u64, &AccountKey, &str),
        now: Timestamp,
    ) -> Option<StaleKey> {
        let mut claim = self.target(target);
        let mut claims = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if !claims.use_generation(claim.generation) {
            return None;
        }
        let wait = if let Some(entry) = claims.values.get_mut(&claim.name) {
            if entry.retry.is_some() {
                return None;
            }
            if entry.in_progress {
                let next = Arc::new(Notify::new());
                entry.retry = Some(next.clone());
                Some(next)
            } else {
                None
            }
        } else {
            None
        };
        if wait.is_none() {
            claims.begin(&claim.name, now);
            claim.active = true;
        }
        drop(claims);
        Some(match wait {
            Some(done) => StaleKey::Wait(claim, done),
            None => StaleKey::Read(claim),
        })
    }
}

impl Claims {
    fn use_generation(&mut self, generation: u64) -> bool {
        if generation < self.generation {
            return false;
        }
        if generation > self.generation {
            for entry in self.values.values() {
                if let Some(retry) = &entry.retry {
                    retry.notify_one();
                }
            }
            self.values.clear();
            self.generation = generation;
        }
        true
    }

    fn begin(&mut self, name: &Key, now: Timestamp) {
        self.values.insert(
            name.clone(),
            Entry {
                at: now,
                in_progress: true,
                empty: false,
                retry: None,
            },
        );
    }
}

impl KeyClaim {
    fn resume(&mut self, gate: &Arc<Notify>, now: Timestamp) -> bool {
        let mut claims = self.claims.lock().unwrap_or_else(|e| e.into_inner());
        if claims.generation != self.generation
            || !claims.values.get(&self.name).is_some_and(|entry| {
                !entry.in_progress
                    && entry
                        .retry
                        .as_ref()
                        .is_some_and(|retry| Arc::ptr_eq(retry, gate))
            })
        {
            return false;
        }
        claims.begin(&self.name, now);
        self.active = true;
        true
    }

    pub fn complete(&self, now: Timestamp, empty: bool, apply: impl FnOnce()) {
        let mut claims = self.claims.lock().unwrap_or_else(|e| e.into_inner());
        if self.active
            && claims.generation == self.generation
            && let Some(entry) = claims
                .values
                .get_mut(&self.name)
                .filter(|entry| entry.retry.is_none())
        {
            entry.at = now;
            entry.empty = empty;
            apply();
        }
    }
}

impl Drop for KeyClaim {
    fn drop(&mut self) {
        let mut claims = self.claims.lock().unwrap_or_else(|e| e.into_inner());
        if self.active
            && claims.generation == self.generation
            && let Some(e) = claims.values.get_mut(&self.name)
        {
            e.in_progress = false;
            if let Some(retry) = &e.retry {
                retry.notify_one();
            }
        }
    }
}
