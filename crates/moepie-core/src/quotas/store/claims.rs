use crate::{accounts::AccountKey, clock::Timestamp};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, Weak},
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
    // A cancelled waiter must not reserve the next read forever. Even an
    // expired weak reference still disqualifies the displaced owner.
    retry: Option<Weak<Notify>>,
    needs_fresh: bool,
}

impl Entry {
    fn waiter(&self) -> Option<Arc<Notify>> {
        self.retry.as_ref()?.upgrade()
    }
}

#[derive(PartialEq, Eq)]
enum Role {
    Pending,
    Owner,
    Cached,
}

#[derive(Default)]
pub(super) struct Gate(Arc<Mutex<Claims>>);
pub struct KeyClaim {
    claims: Arc<Mutex<Claims>>,
    generation: u64,
    name: Key,
    role: Role,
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
            role: Role::Pending,
        }
    }

    /// A snapshot may be sampled concurrently with other snapshots. It never
    /// reserves the slot and must pass the same check again at publication.
    pub(super) fn cached(&self, target: (u64, &AccountKey, &str)) -> Option<KeyClaim> {
        let mut claim = self.target(target);
        let mut claims = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if !claims.use_generation(claim.generation) || !claims.cache_allowed(&claim.name) {
            return None;
        }
        claim.role = Role::Cached;
        Some(claim)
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
                || entry.waiter().is_some()
                || entry.at.checked_add(ttl).is_ok_and(|at| at > now)
        }) {
            return None;
        }
        claims.begin(&claim.name, now, false);
        claim.role = Role::Owner;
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
            if entry.waiter().is_some() {
                return None;
            }
            if entry.in_progress {
                let next = Arc::new(Notify::new());
                entry.needs_fresh = true;
                entry.retry = Some(Arc::downgrade(&next));
                Some(next)
            } else {
                None
            }
        } else {
            None
        };
        if wait.is_none() {
            claims.begin(&claim.name, now, true);
            claim.role = Role::Owner;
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
                if let Some(retry) = entry.waiter() {
                    retry.notify_one();
                }
            }
            self.values.clear();
            self.generation = generation;
        }
        true
    }

    fn cache_allowed(&self, name: &Key) -> bool {
        self.values
            .get(name)
            .is_none_or(|entry| !entry.in_progress && !entry.needs_fresh)
    }

    fn begin(&mut self, name: &Key, now: Timestamp, refused: bool) {
        let needs_fresh = refused || self.values.get(name).is_some_and(|entry| entry.needs_fresh);
        self.values.insert(
            name.clone(),
            Entry {
                at: now,
                in_progress: true,
                empty: false,
                retry: None,
                needs_fresh,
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
                        .waiter()
                        .is_some_and(|retry| Arc::ptr_eq(&retry, gate))
            })
        {
            return false;
        }
        claims.begin(&self.name, now, true);
        self.role = Role::Owner;
        true
    }

    /// The provider can populate its own cache before this gate accepts the
    /// response. A refusal blocks re-import until a real sample succeeds.
    pub fn publish_subscription(&self, fresh: bool, apply: impl FnOnce()) {
        if self.role == Role::Cached {
            let claims = self.claims.lock().unwrap_or_else(|e| e.into_inner());
            if claims.generation == self.generation && claims.cache_allowed(&self.name) {
                apply();
            }
            return;
        }
        self.with_owner(|entry| {
            if fresh {
                entry.needs_fresh = false;
            }
            if !entry.needs_fresh {
                apply();
            }
        });
    }

    pub fn complete(&self, now: Timestamp, empty: bool, apply: impl FnOnce()) {
        self.with_owner(|entry| {
            entry.at = now;
            entry.empty = empty;
            apply();
        });
    }

    fn with_owner(&self, apply: impl FnOnce(&mut Entry)) {
        let mut claims = self.claims.lock().unwrap_or_else(|e| e.into_inner());
        if self.role == Role::Owner
            && claims.generation == self.generation
            && let Some(entry) = claims
                .values
                .get_mut(&self.name)
                .filter(|entry| entry.retry.is_none())
        {
            apply(entry);
        }
    }
}

impl Drop for KeyClaim {
    fn drop(&mut self) {
        if self.role != Role::Owner {
            return;
        }
        let mut claims = self.claims.lock().unwrap_or_else(|e| e.into_inner());
        if claims.generation == self.generation
            && let Some(e) = claims.values.get_mut(&self.name)
        {
            e.in_progress = false;
            if let Some(retry) = e.waiter() {
                retry.notify_one();
            }
        }
    }
}
