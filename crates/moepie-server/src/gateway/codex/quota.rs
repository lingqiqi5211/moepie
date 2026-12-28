//! Read-only subscription usage and the live routing samples it supplements.
#[cfg(test)]
#[path = "../../../../../tests/unit-rust/tests/assembly/codex_quota_cache.rs"]
mod tests;

use super::{Authorized, Checkout, Host, Ready, Reason, VERSION, expired_reply, platform};
use moepie_core::{
    accounts::{AccountKey, Snapshot, Store, codex::ID},
    allowance::{Allowance, Limit},
    clock::Timestamp,
    logins::{Error, Observed},
};
use moepie_gateway::{codex::limits, live::Frame, plan::Readings};
use reqwest::{Method, Request, header};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, Weak},
    time::Duration,
};
use tokio::{task::JoinSet, time::Instant};

const REFRESH: Duration = Duration::from_secs(60);
const UNKNOWN_RESET_TTL: Duration = Duration::from_secs(15 * 60);
const SEATS: usize = 256;
const WINDOWS: usize = 16;
const IN_FLIGHT: usize = 4;

pub(super) enum Sample {
    Reply,
    Usage(Option<String>),
}

#[derive(Default)]
pub(super) struct Cache(Mutex<State>);
#[derive(Default)]
struct State {
    entries: HashMap<AccountKey, Entry>,
    flights: usize,
}
struct Entry {
    snapshot: Weak<Snapshot>,
    credential: Option<Credential>,
    windows: HashMap<(Duration, String), (Instant, Limit)>,
    plan: Option<(Instant, String)>,
    used: Instant,
    tried: Option<Instant>,
    pending: Option<(Weak<Snapshot>, Instant)>,
}
struct Credential {
    since: Instant,
    checked_at: Instant,
    observed: Observed,
    access_only: bool,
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

    pub(super) fn confirm(&self, checkout: &Checkout) {
        let mut state = self.lock();
        let row = state.entry(&checkout.key, &checkout.snapshot, Instant::now());
        if let Some(before) = &mut row.credential {
            if before.checked_at > checkout.checked_at {
                return;
            }
            if row.snapshot.ptr_eq(&checkout.snapshot) && before.matches(checkout) {
                before.checked_at = checkout.checked_at;
                return;
            }
            row.windows.clear();
            row.plan = None;
            row.tried = None;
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
        });
    }

    fn claim(self: &Arc<Self>, key: &AccountKey, snapshot: &Weak<Snapshot>) -> Option<Flight> {
        let now = Instant::now();
        let mut state = self.lock();
        if state.flights >= IN_FLIGHT {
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
        state.flights += 1;
        Some(Flight(self.clone()))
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
            .filter(|e| e.accepts(checkout))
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

    fn attempted(&self, checkout: &Checkout, sent: Instant) {
        let mut state = self.lock();
        let Some(entry) = state
            .entries
            .get_mut(&checkout.key)
            .filter(|e| e.accepts(checkout))
        else {
            return;
        };
        entry.tried = Some(entry.tried.map_or(sent, |last| last.max(sent)));
    }

    fn project(&self, readings: &mut Readings, snapshot: &Arc<Snapshot>, now: Timestamp) {
        let state = self.lock();
        let snapshot = Arc::downgrade(snapshot);
        let tick = Instant::now();
        if let Some(pool) = readings.accounts.get_mut(ID) {
            for row in pool {
                let key = AccountKey {
                    provider: ID.to_owned(),
                    id: row.id.clone(),
                };
                let Some(entry) = state
                    .entries
                    .get(&key)
                    .filter(|entry| entry.snapshot.ptr_eq(&snapshot))
                else {
                    continue;
                };
                if let Some((_, plan)) = &entry.plan {
                    row.plan.clone_from(plan);
                }
                let limits: Vec<_> = entry
                    .windows
                    .values()
                    .filter_map(|(at, limit)| {
                        limit
                            .resets
                            .map_or(
                                tick.saturating_duration_since(*at) < UNKNOWN_RESET_TTL,
                                |reset| reset > now,
                            )
                            .then(|| limit.clone())
                    })
                    .collect();
                if !limits.is_empty() {
                    readings.allowances.insert(
                        format!("{ID}@{}", row.id.to_ascii_lowercase()),
                        Allowance {
                            limits,
                            ..Default::default()
                        },
                    );
                }
            }
        }
    }
}
struct Flight(Arc<Cache>);
impl Drop for Flight {
    fn drop(&mut self) {
        self.0.lock().flights -= 1;
    }
}

impl Host {
    pub(super) fn snapshot(&self, frame: &Frame, now: Timestamp) -> Option<Arc<Snapshot>> {
        let running = self.runtime.pin();
        if !Arc::ptr_eq(&frame.generation, &running.generation) {
            return None;
        }
        running
            .accounts
            .as_ref()?
            .snapshot(&frame.generation.providers, now)
            .ok()
    }

    pub(super) async fn read_frame(&self, frame: &Frame, now: Timestamp) -> Option<Readings> {
        let mut readings = frame.subscription_readings(now)?;
        let Some(snapshot) = self.snapshot(frame, now) else {
            return Some(readings);
        };
        let Some(provider) = frame.generation.providers.get(ID) else {
            return Some(readings);
        };
        let mut tasks = JoinSet::new();
        if let Some(rows) = snapshot.accounts.get(ID) {
            for row in rows.iter().filter(|row| {
                row.login.enabled() && (row.caps.percent != 0 || !row.caps.windows.is_empty())
            }) {
                let Some(flight) = self
                    .quotas
                    .claim(&row.login.key, &Arc::downgrade(&snapshot))
                else {
                    continue;
                };
                let host = self.clone();
                let ask = Authorized {
                    generation: frame.generation.clone(),
                    key: row.login.key.clone(),
                    user: row.login.user.clone(),
                    revision: provider.revision(),
                    model: None,
                    test_off: false,
                };
                tasks.spawn(async move {
                    let _flight = flight;
                    let _ = host.read_usage(&ask).await;
                });
            }
        }
        // A slow GET never stalls unrelated lanes or replaces known readings
        // with an outage. The frame's caller still has its own overall budget.
        let _ = tokio::time::timeout(Duration::from_secs(4), async {
            while tasks.join_next().await.is_some() {}
        })
        .await;
        drop(tasks);
        if self
            .snapshot(frame, now)
            .is_some_and(|active| Arc::ptr_eq(&active, &snapshot))
        {
            self.quotas.project(&mut readings, &snapshot, now);
        }
        Some(readings)
    }

    async fn read_usage(&self, ask: &Authorized) -> Result<(), Error> {
        let mut ready = self.ready(ask).await?;
        let mut sent = Instant::now();
        self.quotas.attempted(&ready.checkout, sent);
        let mut observed = usage(&ready).await?;
        if rejected(&observed) {
            if ready.checkout.access_only {
                self.mark_access_only(&ready.checkout).await?;
                return Err(Error::Refused);
            }
            ready = self
                .renew(ask, &ready.checkout, Reason::Unauthorized)
                .await?;
            sent = Instant::now();
            self.quotas.attempted(&ready.checkout, sent);
            observed = usage(&ready).await?;
            if rejected(&observed) {
                self.mark_renewed(&ready.checkout).await?;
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

fn rejected(reply: &(u16, Vec<u8>)) -> bool {
    reply.0 == 401
        && (expired_reply(&reply.1) || moepie_core::outage::revoked_sign_in(reply.0, &reply.1))
}

async fn usage(ready: &Ready) -> Result<(u16, Vec<u8>), Error> {
    let base = moepie_protocol::vendor::CODEX_BASE.trim_end_matches("/codex");
    let mut request = Request::new(
        Method::GET,
        format!("{base}/wham/usage")
            .parse()
            .map_err(|_| Error::Network)?,
    );
    if let Some(local) = ready.checkout.loopback {
        local.apply(request.url_mut());
    }
    let h = request.headers_mut();
    let access = ready.auth.access();
    let token = std::str::from_utf8(&access.0).map_err(|_| Error::Unavailable)?;
    let mut auth = header::HeaderValue::from_str(&format!("Bearer {token}"))
        .map_err(|_| Error::Unavailable)?;
    auth.set_sensitive(true);
    h.insert(header::AUTHORIZATION, auth);
    h.insert(
        "chatgpt-account-id",
        ready
            .auth
            .account_id
            .parse()
            .map_err(|_| Error::Unavailable)?,
    );
    h.insert(
        "originator",
        header::HeaderValue::from_static("codex_cli_rs"),
    );
    h.insert(
        header::ACCEPT,
        header::HeaderValue::from_static("application/json"),
    );
    h.insert(
        header::USER_AGENT,
        format!("codex_cli_rs/{VERSION} {}", platform())
            .parse()
            .map_err(|_| Error::Unavailable)?,
    );
    ready.network.send(request).await
}
