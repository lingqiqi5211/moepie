//! Read-only subscription usage and the live routing samples it supplements.
mod frame;
mod report;
#[cfg(test)]
#[path = "../../../../../tests/unit-rust/tests/assembly/codex_quota_cache.rs"]
mod tests;

use super::{Authorized, Checkout, Host, Ready, Reason, RoutePolicy, expired_reply};
use crate::signin::codex::RouteScope;
use moepie_core::{
    accounts::{
        AccountKey, Snapshot, Store,
        codex::{
            ID,
            maintenance::{self, Credits, ResetReason, Settings, expiry_allowance},
        },
    },
    allowance::Limit,
    clock::Timestamp,
    logins::{Error, Observed},
};
use moepie_gateway::{codex::limits, plan::Readings};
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
    weeks: HashMap<(AccountKey, String), watch::Receiver<bool>>,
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
    credits: Option<(Instant, bool)>,
    resets: Option<(Instant, Option<Timestamp>)>,
    week: Option<Instant>,
    week_reset: Option<Instant>,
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
            credits: None,
            resets: None,
            week: None,
            week_reset: None,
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
                row.credits = None;
                row.resets = None;
                row.week = None;
                row.week_reset = None;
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
        seat: &moepie_core::accounts::codex::Observation,
        mode: moepie_gateway::own::quotas::Request,
    ) -> Option<Flight> {
        let observed = &seat.observed;
        let access_only = seat.access_only;
        let force = mode.forced();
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
        let fresh = |last| !force && now.saturating_duration_since(last) < REFRESH;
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
        if let Sample::Usage(plan) = sample {
            if let Some(plan) = plan
                && entry.plan.as_ref().is_none_or(|(at, _)| sent >= *at)
            {
                entry.plan = Some((sent, plan));
            }
            if entry.credits.is_none_or(|(at, _)| sent >= at) {
                let available = values.iter().any(|l| l.credits);
                entry.credits = Some((sent, available));
                for (_, limit) in entry.windows.values_mut() {
                    limit.credits = available;
                }
            }
        }
        let available = entry.credits.is_some_and(|(_, available)| available);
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
            // Limit-only replies update usage, but carry no paid balance.
            limit.credits = available;
            entry.windows.insert(key, (sent, limit));
        }
    }

    pub(super) fn start_week(self: &Arc<Self>, checkout: &Checkout, began: Instant) -> Week {
        let mut state = self.lock();
        if state.closed {
            return Week::Done(false);
        }
        let key = (checkout.key.clone(), checkout.observed.seat.clone());
        if let Some(wait) = state.weeks.get(&key) {
            return Week::Wait(wait.clone());
        }
        let Some(row) = state
            .entries
            .get_mut(&checkout.key)
            .filter(|r| r.accepts(checkout))
        else {
            return Week::Done(false);
        };
        if row.week_reset.is_some_and(|at| at > began) {
            return Week::Done(true);
        }
        let now = Instant::now();
        if row.week.is_some_and(|next| next > now) {
            return Week::Done(false);
        }
        row.week = Some(now + Duration::from_secs(600));
        let (done, wait) = watch::channel(false);
        state.weeks.insert(key.clone(), wait.clone());
        Week::Start(
            WeekFlight {
                cache: self.clone(),
                key,
                done,
            },
            wait,
        )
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

    pub(super) fn restarted(
        &self,
        checkout: &Checkout,
        completed: Instant,
        reset: Option<ResetReason>,
    ) {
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
            if reset.is_some() {
                entry.expiry_check = None;
            }
            if reset == Some(ResetReason::Week) {
                entry.week_reset = Some(completed);
            }
        }
    }

    pub(super) fn warm_limits(&self, checkout: &Checkout) -> Vec<Limit> {
        self.lock()
            .entries
            .get(&checkout.key)
            .filter(|entry| entry.accepts(checkout))
            .into_iter()
            .flat_map(|entry| entry.windows.values().map(|(_, limit)| limit.clone()))
            .collect()
    }

    async fn drain(&self) {
        let (reads, weeks) = {
            let mut state = self.lock();
            state.closed = true;
            (
                state.flights.iter().map(|item| item.done.clone()).collect(),
                state.weeks.values().cloned().collect::<Vec<_>>(),
            )
        };
        finish(reads).await;
        for wait in weeks {
            wait_week(wait).await;
        }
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
                        let cap = readings.caps.entry(lane.clone()).or_default();
                        cap.no_credits = true;
                        cap.unread = "current Codex subscription usage is unavailable".into();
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
                if entry
                    .credits
                    .is_some_and(|(sent, _)| tick.saturating_duration_since(sent) < REFRESH)
                    && limits.iter().any(maintenance::window)
                    && let Some(cap) = readings.caps.get_mut(&lane)
                    && cap.no_credits
                {
                    cap.unread.clear();
                }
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
pub(super) enum Week {
    Start(WeekFlight, watch::Receiver<bool>),
    Wait(watch::Receiver<bool>),
    Done(bool),
}

pub(super) struct WeekFlight {
    cache: Arc<Cache>,
    key: (AccountKey, String),
    done: watch::Sender<bool>,
}

impl WeekFlight {
    pub(super) fn finish(self, reset: bool) {
        self.done.send_replace(reset);
    }
}

impl Drop for WeekFlight {
    fn drop(&mut self) {
        self.cache.lock().weeks.remove(&self.key);
    }
}

pub(super) async fn wait_week(mut wait: watch::Receiver<bool>) -> bool {
    let _ = wait.changed().await;
    *wait.borrow()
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

    async fn read_usage(&self, ask: &Authorized, flight: &Flight) -> Result<Instant, Error> {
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
        match observed.0 {
            200..=299 => {}
            401 | 403 => return Err(Error::Refused),
            408 | 429 | 500..=599 => return Err(Error::Network),
            _ => return Err(Error::Unavailable),
        }
        let now = self.runtime.clock.now();
        let sample = limits::usage(&observed.1, now).ok_or(Error::Network)?;
        self.quotas.note(
            &ready.checkout,
            sent,
            sample.limits,
            Sample::Usage(sample.plan),
        );
        Ok(sent)
    }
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
