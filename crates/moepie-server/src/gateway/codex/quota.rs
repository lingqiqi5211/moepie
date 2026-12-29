//! Read-only subscription usage and the live routing samples it supplements.
#[cfg(test)]
#[path = "../../../../../tests/unit-rust/tests/assembly/codex_quota_cache.rs"]
mod tests;

use super::{Authorized, Checkout, Host, Ready, Reason, RoutePolicy, expired_reply};
use crate::signin::codex::RouteScope;
use moepie_core::{
    accounts::{
        AccountKey, Discovery, Snapshot, Store,
        codex::{
            ID,
            maintenance::{Credits, ResetReason, Settings, expiry_allowance},
        },
    },
    allowance::Limit,
    clock::Timestamp,
    logins::{Error, Observed},
};
use moepie_gateway::{
    codex::limits,
    live::{Frame, Subscriptions},
    plan::Readings,
};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, Weak},
    time::Duration,
};
use tokio::{
    sync::watch,
    time::{Instant, timeout_at},
};

const REFRESH: Duration = Duration::from_secs(60);
const UNKNOWN_RESET_TTL: Duration = Duration::from_secs(15 * 60);
const SEATS: usize = 256;
const WINDOWS: usize = 16;
const IN_FLIGHT: usize = 4;
const ROUTING_WAIT: Duration = Duration::from_secs(4);
const USAGE_TIMEOUT: Duration = Duration::from_secs(20);

pub(super) enum Sample {
    Reply,
    Usage(Option<String>),
}

#[derive(Default)]
pub(super) struct Cache(Mutex<State>);
#[derive(Default)]
struct State {
    entries: HashMap<AccountKey, Entry>,
    flights: Vec<Pending>,
    closed: bool,
}
struct Pending {
    done: watch::Receiver<()>,
    key: AccountKey,
    observed: Observed,
    access_only: bool,
    phase: Phase,
}
#[derive(PartialEq, Eq)]
enum Phase {
    Reading,
    // While publication blocks new claims, each of the other IN_FLIGHT - 1
    // readers can send at most an initial GET and a recheck. Discard these
    // identities as soon as this checkout returns.
    Renewing { covered: Vec<Observed> },
    Rechecking,
}
impl Pending {
    fn reserves(&self, key: &AccountKey, observed: &Observed, access_only: bool) -> bool {
        // Only renewable credentials can be published by a rotation. A manual
        // access-only replacement has its own reader even in the same workspace.
        self.key == *key
            && self.access_only == access_only
            && match self.phase {
                Phase::Renewing { .. } => self.observed.seat == observed.seat,
                Phase::Reading | Phase::Rechecking => self.observed == *observed,
            }
    }
}
struct Entry {
    snapshot: Weak<Snapshot>,
    credential: Option<Credential>,
    windows: HashMap<(Duration, String), (Instant, Limit)>,
    plan: Option<(Instant, String)>,
    resets: Option<(Instant, Option<Timestamp>)>,
    week: Option<Instant>,
    expiry_check: Option<ExpiryCheck>,
    changed: Option<Instant>,
    used: Instant,
    tried: Option<Instant>,
    pending: Option<(Weak<Snapshot>, Instant)>,
}
struct ExpiryCheck {
    tick: Instant,
    wall: Timestamp,
    lead: Duration,
}

impl ExpiryCheck {
    fn next((tick, now): (Instant, Timestamp), lead: Duration, delay: Duration) -> Self {
        Self {
            tick: tick + delay,
            wall: now.checked_add(delay).unwrap_or(Timestamp::MAX),
            lead,
        }
    }
}

struct Credential {
    since: Instant,
    checked_at: Instant,
    observed: Observed,
    access_only: bool,
    policy: Arc<RoutePolicy>,
    user: String,
}
impl Credential {
    fn matches(&self, checkout: &Checkout) -> bool {
        self.observed == checkout.observed && self.access_only == checkout.access_only
    }
}
impl State {
    fn entry(&mut self, key: &AccountKey, snapshot: &Weak<Snapshot>, now: Instant) -> &mut Entry {
        if !self.entries.contains_key(key)
            && self.entries.len() >= SEATS
            && let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, e)| e.used)
                .map(|(k, _)| k.clone())
        {
            self.entries.remove(&oldest);
        }
        let entry = self
            .entries
            .entry(key.clone())
            .or_insert_with(|| Entry::new(snapshot, now));
        entry.used = now;
        entry
    }
}
impl Entry {
    fn new(snapshot: &Weak<Snapshot>, now: Instant) -> Self {
        Self {
            snapshot: snapshot.clone(),
            credential: None,
            windows: HashMap::new(),
            plan: None,
            resets: None,
            week: None,
            expiry_check: None,
            changed: None,
            used: now,
            tried: None,
            pending: None,
        }
    }

    fn accepts(&self, checkout: &Checkout) -> bool {
        self.snapshot.ptr_eq(&checkout.snapshot)
            && self.credential.as_ref().is_some_and(|credential| {
                checkout.checked_at >= credential.since && credential.matches(checkout)
            })
    }
}
impl Cache {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn confirm(&self, checkout: &Checkout, (policy, user): RouteScope) {
        let mut state = self.lock();
        let row = state.entry(&checkout.key, &checkout.snapshot, Instant::now());
        if let Some(before) = &mut row.credential {
            if before.checked_at > checkout.checked_at {
                return;
            }
            if before.matches(checkout) && before.policy == policy && before.user == user {
                if row.snapshot.ptr_eq(&checkout.snapshot) {
                    before.checked_at = checkout.checked_at;
                    return;
                }
            } else {
                row.windows.clear();
                row.plan = None;
                row.resets = None;
                row.week = None;
                row.expiry_check = None;
                row.changed = None;
                row.tried = None;
            }
        }
        if !row.snapshot.ptr_eq(&checkout.snapshot) {
            row.tried = row
                .pending
                .take()
                .filter(|(scope, _)| scope.ptr_eq(&checkout.snapshot))
                .map(|(_, at)| at);
            row.snapshot = checkout.snapshot.clone();
        }
        row.credential = Some(Credential {
            since: checkout.checked_at,
            checked_at: checkout.checked_at,
            observed: checkout.observed.clone(),
            access_only: checkout.access_only,
            policy,
            user,
        });
    }

    fn claim(
        self: &Arc<Self>,
        key: &AccountKey,
        snapshot: &Weak<Snapshot>,
        observed: &Observed,
        access_only: bool,
    ) -> Option<Flight> {
        let now = Instant::now();
        let mut state = self.lock();
        // Another seat can publish a new snapshot while this GET is in flight.
        if state.closed
            || state.flights.len() >= IN_FLIGHT
            || state
                .flights
                .iter()
                .any(|p| p.reserves(key, observed, access_only))
        {
            return None;
        }
        let row = state.entry(key, snapshot, now);
        let fresh = |last| now.saturating_duration_since(last) < REFRESH;
        if row.snapshot.ptr_eq(snapshot) {
            if row.tried.is_some_and(fresh) {
                return None;
            }
            row.tried = Some(now);
        } else {
            if row
                .pending
                .as_ref()
                .is_some_and(|(scope, last)| scope.ptr_eq(snapshot) && fresh(*last))
            {
                return None;
            }
            row.pending = Some((snapshot.clone(), now));
        }
        let (done, waiting) = watch::channel(());
        state.flights.push(Pending {
            done: waiting,
            key: key.clone(),
            observed: observed.clone(),
            access_only,
            phase: Phase::Reading,
        });
        Some(Flight {
            cache: self.clone(),
            done,
        })
    }

    pub(super) fn note(
        &self,
        checkout: &Checkout,
        sent: Instant,
        values: Vec<Limit>,
        sample: Sample,
    ) {
        let mut state = self.lock();
        let Some(entry) = state
            .entries
            .get_mut(&checkout.key)
            .filter(|e| e.accepts(checkout) && e.changed.is_none_or(|at| sent >= at))
        else {
            return;
        };
        if let Sample::Usage(Some(plan)) = sample
            && entry.plan.as_ref().is_none_or(|(at, _)| sent >= *at)
        {
            entry.plan = Some((sent, plan));
        }
        entry.used = Instant::now();
        for mut limit in values.into_iter().take(WINDOWS) {
            let key = (limit.span, limit.model.clone());
            if let Some((last, old)) = entry.windows.get(&key) {
                if sent < *last {
                    continue;
                }
                limit.resets = limit.resets.or(old.resets);
                limit.name.clone_from(&old.name);
            } else if entry.windows.len() >= WINDOWS {
                continue;
            }
            entry.windows.insert(key, (sent, limit));
        }
    }

    pub(super) fn start_week(&self, checkout: &Checkout) -> bool {
        let mut state = self.lock();
        let Some(row) = state
            .entries
            .get_mut(&checkout.key)
            .filter(|r| r.accepts(checkout))
        else {
            return false;
        };
        let now = Instant::now();
        if row.week.is_some_and(|next| next > now) {
            return false;
        }
        row.week = Some(now + Duration::from_secs(600));
        true
    }

    pub(super) fn week_available(&self, checkout: &Checkout) {
        let mut state = self.lock();
        if let Some(row) = state
            .entries
            .get_mut(&checkout.key)
            .filter(|r| r.accepts(checkout))
        {
            row.week = Some(Instant::now() + Duration::from_secs(60));
        }
    }

    pub(super) fn start_expiry(
        &self,
        checkout: &Checkout,
        (tick, wall): (Instant, Timestamp),
        lead: Duration,
    ) -> bool {
        let mut state = self.lock();
        let Some(row) = state
            .entries
            .get_mut(&checkout.key)
            .filter(|r| r.accepts(checkout))
        else {
            return false;
        };
        if row
            .expiry_check
            .as_ref()
            .is_some_and(|next| next.lead == lead && next.tick > tick && next.wall > wall)
        {
            return false;
        }
        row.expiry_check = Some(ExpiryCheck::next(
            (tick, wall),
            lead,
            Duration::from_secs(300),
        ));
        true
    }

    pub(super) fn defer_expiry(
        &self,
        checkout: &Checkout,
        tick: (Instant, Timestamp),
        lead: Duration,
        delay: Duration,
    ) {
        let mut state = self.lock();
        if let Some(row) = state
            .entries
            .get_mut(&checkout.key)
            .filter(|r| r.accepts(checkout))
        {
            row.expiry_check = Some(ExpiryCheck::next(tick, lead, delay));
        }
    }

    pub(super) fn reset_expiry(
        &self,
        checkout: &Checkout,
        sent: Instant,
        until: Option<Timestamp>,
    ) {
        if let Some(entry) = self.lock().entries.get_mut(&checkout.key).filter(|entry| {
            entry.accepts(checkout)
                && entry.changed.is_none_or(|at| sent >= at)
                && entry.resets.is_none_or(|(at, _)| sent >= at)
        }) {
            entry.resets = Some((sent, until));
        }
    }

    pub(super) fn restarted(&self, checkout: &Checkout, completed: Instant) {
        if let Some(entry) = self
            .lock()
            .entries
            .get_mut(&checkout.key)
            .filter(|e| e.accepts(checkout))
        {
            entry.changed = Some(completed);
            entry.windows.retain(|_, (sent, _)| *sent >= completed);
            entry.resets = None;
            entry.tried = None;
        }
    }

    async fn drain(&self) {
        let reads = {
            let mut state = self.lock();
            state.closed = true;
            state.flights.iter().map(|item| item.done.clone()).collect()
        };
        finish(reads).await;
    }

    fn project(
        &self,
        readings: &mut Readings,
        snapshot: &Snapshot,
        policy: &RoutePolicy,
        (now, settings): (Timestamp, &Settings),
    ) {
        let state = self.lock();
        let tick = Instant::now();
        if let Some(pool) = readings.accounts.get_mut(ID) {
            for row in pool {
                let key = AccountKey {
                    provider: ID.to_owned(),
                    id: row.id.clone(),
                };
                let Some(current) = snapshot.codex_credentials.get(&key) else {
                    continue;
                };
                let lane = format!("{ID}@{}", row.id.to_ascii_lowercase());
                if settings.resets(&row.user, ResetReason::Week) {
                    readings.codex_week_resets.insert(lane.clone());
                }
                match settings.credits(&row.user) {
                    Credits::Off => {
                        readings.caps.entry(lane.clone()).or_default().no_credits = true
                    }
                    Credits::Last => {
                        readings.credits_last.insert(lane.clone());
                    }
                    Credits::On => (),
                }
                // An expired or rejected credential must be rechecked after
                // rotation before the seat can take another turn.
                if state.flights.iter().any(|p| {
                    p.phase != Phase::Reading
                        && p.reserves(&key, &current.observed, current.access_only)
                }) {
                    row.disabled = true;
                    row.test_off = false;
                    continue;
                }
                let Some(entry) = state.entries.get(&key).filter(|entry| {
                    entry.credential.as_ref().is_some_and(|credential| {
                        credential.observed == current.observed
                            && credential.access_only == current.access_only
                            && credential.user == row.user
                            && credential.policy.as_ref() == policy
                    })
                }) else {
                    continue;
                };
                if let Some((_, plan)) = &entry.plan {
                    row.plan.clone_from(plan);
                }
                let limits: Vec<_> = entry
                    .windows
                    .values()
                    .filter(|(at, limit)| {
                        limit.resets.map_or(
                            tick.saturating_duration_since(*at) < UNKNOWN_RESET_TTL,
                            |reset| reset > now,
                        )
                    })
                    .map(|(_, limit)| limit.clone())
                    .collect();
                if !limits.is_empty() {
                    let expiry = entry
                        .resets
                        .filter(|(sent, _)| {
                            settings.resets(&row.user, ResetReason::Expiring)
                                && tick.saturating_duration_since(*sent)
                                    < Duration::from_secs(35 * 60)
                        })
                        .and_then(|(_, until)| until);
                    readings
                        .allowances
                        .insert(lane, expiry_allowance(limits, expiry, settings.lead(), now));
                }
            }
        }
    }
}
// The worker owns the only sender. A dropped routing future releases
// its receiver without cancelling a recheck or its local publication.
pub(super) struct Flight {
    cache: Arc<Cache>,
    done: watch::Sender<()>,
}
impl Flight {
    fn attempted(&self, checkout: &Checkout, sent: Instant) -> Result<(), Error> {
        let waiting = self.done.subscribe();
        let mut state = self.cache.lock();
        let flights = &mut state.flights;
        let index = flights
            .iter()
            .position(|p| p.done.same_channel(&waiting))
            .ok_or(Error::Unavailable)?;
        // Reserving a workspace during publication does not own its next GET.
        // Elect the first reader of the exact credential under the cache lock.
        let covered = matches!(&flights[index].phase,
            Phase::Renewing { covered } if covered.contains(&checkout.observed));
        let same_scope =
            |p: &Pending| p.reserves(&checkout.key, &checkout.observed, checkout.access_only);
        if covered
            || flights.iter().enumerate().any(|(i, p)| {
                i != index && !matches!(p.phase, Phase::Renewing { .. }) && same_scope(p)
            })
        {
            flights.swap_remove(index);
            return Err(Error::Busy);
        }
        for (i, other) in flights.iter_mut().enumerate() {
            if i != index
                && same_scope(other)
                && let Phase::Renewing { covered } = &mut other.phase
            {
                covered.push(checkout.observed.clone());
            }
        }
        let pending = &mut flights[index];
        pending.observed = checkout.observed.clone();
        if matches!(pending.phase, Phase::Renewing { .. }) {
            pending.phase = Phase::Rechecking;
        }
        if let Some(entry) = state
            .entries
            .get_mut(&checkout.key)
            .filter(|e| e.accepts(checkout))
        {
            entry.tried = Some(entry.tried.map_or(sent, |last| last.max(sent)));
        }
        Ok(())
    }

    pub(super) fn recovering(&self, checkout: &Checkout) {
        let waiting = self.done.subscribe();
        if let Some(item) = self
            .cache
            .lock()
            .flights
            .iter_mut()
            .find(|p| p.done.same_channel(&waiting))
        {
            item.observed = checkout.observed.clone();
            item.phase = if checkout.access_only {
                Phase::Rechecking
            } else {
                Phase::Renewing {
                    covered: Vec::new(),
                }
            };
        }
    }
}
impl Drop for Flight {
    fn drop(&mut self) {
        let waiting = self.done.subscribe();
        self.cache
            .lock()
            .flights
            .retain(|item| !item.done.same_channel(&waiting));
    }
}

async fn finish(reads: Vec<watch::Receiver<()>>) {
    for mut read in reads {
        let _ = read.changed().await;
    }
}

impl Host {
    pub(in crate::gateway) async fn drain_usage(&self) {
        self.quotas.drain().await;
    }

    pub(super) async fn read_frame(&self, frame: &Frame, now: Timestamp) -> Option<Readings> {
        let Some(provider) = frame
            .generation
            .providers
            .get(ID)
            .filter(|p| p.account_only)
        else {
            return frame.subscription_readings(now);
        };
        let initial = self.runtime.pin();
        let Some(subscriptions) = &frame.subscriptions else {
            return frame.subscription_readings(now);
        };
        let Ok(snapshot) = subscriptions.snapshot(&frame.generation, now) else {
            return frame.subscription_readings(now);
        };
        let mut readings = subscriptions.read_snapshot(&frame.generation, snapshot.clone());
        if !matches!(
            snapshot.discovery,
            Discovery::Enabled | Discovery::Recovered
        ) || snapshot.unavailable.contains(ID)
        {
            return Some(readings);
        }
        if !Arc::ptr_eq(&frame.generation, &initial.generation) {
            return Some(without_codex(readings));
        }
        let policy = Arc::new(RoutePolicy::new(&frame.generation, provider));
        let settings = self.maintenance_settings().await.unwrap_or_default();
        let mut reads = Vec::new();
        if let Some(rows) = snapshot.accounts.get(ID) {
            for row in rows.iter().filter(|row| {
                row.login.enabled()
                    && (row.caps.percent != 0
                        || !row.caps.windows.is_empty()
                        || settings.credits(&row.login.user) != Credits::On
                        || settings.resets(&row.login.user, ResetReason::Week))
            }) {
                let Some(seat) = snapshot.codex_credentials.get(&row.login.key) else {
                    continue;
                };
                let Some(flight) = self.quotas.claim(
                    &row.login.key,
                    &Arc::downgrade(&snapshot),
                    &seat.observed,
                    seat.access_only,
                ) else {
                    continue;
                };
                let host = self.clone();
                let ask = Authorized {
                    generation: frame.generation.clone(),
                    policy: policy.clone(),
                    key: row.login.key.clone(),
                    user: row.login.user.clone(),
                    seat: seat.observed.seat.clone(),
                    access_only: seat.access_only,
                    model: None,
                    test_off: false,
                };
                reads.push(flight.done.subscribe());
                tokio::spawn(async move {
                    let _ = host.read_usage(&ask, &flight).await;
                });
            }
        }
        // A slow GET never stalls unrelated lanes or replaces known readings
        // with an outage. The frame's caller still has its own overall budget.
        let _ = tokio::time::timeout(ROUTING_WAIT, finish(reads)).await;
        let active = self.runtime.pin();
        let now = self.runtime.clock.now();
        let current = active
            .accounts
            .as_ref()
            .and_then(|db| db.snapshot(&active.generation.providers, now).ok());
        let Some(current) = current.filter(|current| {
            initial.same_inputs(&active)
                && snapshot.discovery == current.discovery
                && matches!(current.discovery, Discovery::Enabled | Discovery::Recovered)
                && !current.unavailable.contains(ID)
        }) else {
            return Some(without_codex(readings));
        };
        if !Arc::ptr_eq(&snapshot, &current) {
            update_pool(&mut readings, &snapshot, &current, &active.generation);
        }
        let settings = self.maintenance_settings().await.unwrap_or_default();
        self.quotas
            .project(&mut readings, &current, &policy, (now, &settings));
        Some(readings)
    }

    async fn read_usage(&self, ask: &Authorized, flight: &Flight) -> Result<(), Error> {
        // Bound the network work separately from the caller's wait. Never
        // abandon a blocking rejection write after starting it.
        let deadline = Instant::now() + USAGE_TIMEOUT;
        let mut ready = timeout_at(deadline, self.ready(ask, Some(flight)))
            .await
            .map_err(|_| Error::Timeout)??;
        let mut sent = Instant::now();
        flight.attempted(&ready.checkout, sent)?;
        let mut observed = usage(&ready, deadline).await?;
        if rejected(&observed) {
            flight.recovering(&ready.checkout);
            if ready.checkout.access_only {
                self.mark_access_only(&ready.checkout).await?;
                return Err(Error::Refused);
            }
            ready = timeout_at(
                deadline,
                self.renew(ask, &ready.checkout, Reason::Unauthorized),
            )
            .await
            .map_err(|_| Error::Timeout)??;
            sent = Instant::now();
            flight.attempted(&ready.checkout, sent)?;
            observed = usage(&ready, deadline).await?;
            if rejected(&observed) {
                self.mark_renewed(ready).await?;
                return Err(Error::Refused);
            }
        }
        if !(200..300).contains(&observed.0) {
            return Err(Error::Network);
        }
        let now = self.runtime.clock.now();
        let sample = limits::usage(&observed.1, now).ok_or(Error::Network)?;
        self.quotas.note(
            &ready.checkout,
            sent,
            sample.limits,
            Sample::Usage(sample.plan),
        );
        Ok(())
    }
}

fn update_pool(
    readings: &mut Readings,
    pinned: &Snapshot,
    current: &Snapshot,
    generation: &super::Generation,
) {
    let active = Subscriptions::project(current, generation);
    let seats: HashMap<_, _> = active
        .accounts
        .get(ID)
        .into_iter()
        .flatten()
        .map(|row| (&row.id, row))
        .collect();
    // Keep pinned membership, order and route facts. The matching workspace
    // can only become less available while this request is waiting.
    if let Some(rows) = readings.accounts.get_mut(ID) {
        rows.retain_mut(|row| {
            let Some(fresh) = seats.get(&row.id) else {
                return false;
            };
            let key = AccountKey {
                provider: ID.into(),
                id: row.id.clone(),
            };
            row.disabled |= fresh.disabled;
            row.test_off &= fresh.test_off;
            row.expires_ms = row.expires_ms.into_iter().chain(fresh.expires_ms).min();
            row.user == fresh.user
                && row.models == fresh.models
                && pinned
                    .codex_credentials
                    .get(&key)
                    .zip(current.codex_credentials.get(&key))
                    .is_some_and(|(old, new)| {
                        old.observed.seat == new.observed.seat && old.access_only == new.access_only
                    })
        });
    }
}

fn without_codex(mut readings: Readings) -> Readings {
    readings.accounts.insert(ID.into(), Vec::new());
    Arc::make_mut(&mut readings.unavailable_accounts).insert(ID.into());
    readings
}

pub(super) fn rejected(reply: &(u16, Vec<u8>)) -> bool {
    reply.0 == 401
        && (expired_reply(&reply.1) || moepie_core::outage::revoked_sign_in(reply.0, &reply.1))
}

async fn usage(ready: &Ready, deadline: Instant) -> Result<(u16, Vec<u8>), Error> {
    let base = moepie_protocol::vendor::CODEX_BASE.trim_end_matches("/codex");
    let request = ready.get(&format!("{base}/wham/usage"))?;
    timeout_at(deadline, ready.network.send(request))
        .await
        .map_err(|_| Error::Timeout)?
}
