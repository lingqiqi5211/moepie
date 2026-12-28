//! Cache upstream model lists before applying this request's visibility rules.
#[cfg(test)]
#[path = "../../../../tests/unit-rust/tests/codex_backend/direct_models.rs"]
mod tests;

use super::{
    backend,
    compact::{self, Buffered},
    upstream,
};
use crate::{
    Gateway,
    live::{Frame, Generation, Network},
};
use axum::http::HeaderMap;
use sha2::{Digest, Sha256};
use std::{
    future::Future,
    sync::{Arc, Mutex, MutexGuard, Weak},
    time::Duration,
};
use tokio::{sync::watch, time::Instant};

const WAIT: Duration = Duration::from_secs(3);
const FETCH: Duration = Duration::from_secs(30);
const FRESH: Duration = Duration::from_secs(60);
const STALE: Duration = Duration::from_secs(24 * 60 * 60);
const ENTRIES: usize = 32;
const FLIGHTS: usize = 4;
const BODY: usize = 16 << 20;
const BYTES: usize = 32 << 20;
const HEADERS: usize = 32 << 10;

type List = Arc<Buffered>;

pub(super) async fn read(
    g: &Gateway,
    frame: &Arc<Frame>,
    relay: upstream::Relay<'_>,
) -> Option<List> {
    let network = frame.network.as_ref()?;
    let query = relay.query;
    let req = upstream::relay(relay, Vec::new(), None).ok()?;
    let Some(transport) = g.services().transport.as_ref() else {
        return tokio::time::timeout(WAIT, fetch(g, frame, req))
            .await
            .ok()
            .flatten();
    };
    let mut stop = transport.pool.stop.subscribe();
    if *stop.borrow() {
        return None;
    }
    let Some(digest) = transport.models.digest(g.caller_key(), query, &req.request) else {
        return tokio::time::timeout(WAIT, fetch(g, frame, req))
            .await
            .ok()
            .flatten();
    };
    let key = Key {
        digest,
        generation: Arc::downgrade(&frame.generation),
        network: Arc::downgrade(network),
    };
    let frame = frame.clone();
    let g = g.clone();
    transport
        .models
        .get(key, async move {
            tokio::select! {
                biased;
                _ = stop.wait_for(|stopped| *stopped) => None,
                data = fetch(&g, &frame, req) => data,
            }
        })
        .await
}

async fn fetch(g: &Gateway, frame: &Frame, req: upstream::Prepared) -> Option<List> {
    let result = tokio::time::timeout(FETCH, async {
        let reply = backend::execute(g, frame, req, FETCH).await.ok()?;
        let mut raw = compact::collect_bounded(reply, BODY).await.ok()?;
        let mut headers = HeaderMap::new();
        for name in ["content-type", "etag"] {
            if let Some(value) = raw.headers.remove(name).filter(|v| v.len() <= HEADERS) {
                headers.insert(name, value);
            }
        }
        raw.headers = headers;
        (matches!(raw.status.as_u16(), 401 | 403) || valid(&raw)).then(|| Arc::new(raw))
    })
    .await;
    result.ok().flatten()
}

fn valid(raw: &Buffered) -> bool {
    #[derive(serde::Deserialize)]
    struct Models {
        #[serde(rename = "models")]
        _models: Vec<serde::de::IgnoredAny>,
    }
    raw.status.is_success() && serde_json::from_slice::<Models>(&raw.body).is_ok()
}

struct Key {
    digest: [u8; 32],
    generation: Weak<Generation>,
    network: Weak<dyn Network>,
}
impl Key {
    fn matches(&self, other: &Self) -> bool {
        self.digest == other.digest
            && self.generation.ptr_eq(&other.generation)
            && self.network.ptr_eq(&other.network)
    }
}

pub(super) struct Cache {
    salt: Option<String>,
    state: Mutex<State>,
}
impl Default for Cache {
    fn default() -> Self {
        Self {
            salt: moepie_core::logins::nonce().ok(),
            state: Mutex::default(),
        }
    }
}
#[derive(Default)]
struct State {
    entries: Vec<Entry>,
    flights: usize,
}
struct Entry {
    key: Key,
    used: Instant,
    list: Option<(Instant, List)>,
    flight: Option<watch::Receiver<FlightState>>,
}
#[derive(Clone)]
enum FlightState {
    Running,
    Done(Option<List>),
}

impl Cache {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn digest(&self, caller: &str, query: &str, request: &reqwest::Request) -> Option<[u8; 32]> {
        let salt = self.salt.as_ref()?;
        let mut hash = Sha256::new();
        let mut room = HEADERS;
        let mut add = |data: &[u8]| {
            room = room.checked_sub(8 + data.len())?;
            hash.update((data.len() as u64).to_be_bytes());
            hash.update(data);
            Some(())
        };
        add(salt.as_bytes())?;
        add(caller.as_bytes())?;
        add(query.as_bytes())?;
        add(request.url().as_str().as_bytes())?;
        let h = request.headers();
        let mut names: Vec<_> = h.keys().collect();
        names.sort_unstable_by_key(|name| name.as_str());
        for name in names {
            add(name.as_str().as_bytes())?;
            let values = h.get_all(name);
            add(&(values.iter().count() as u64).to_be_bytes())?;
            for value in values {
                add(value.as_bytes())?;
            }
        }
        Some(hash.finalize().into())
    }

    async fn get(
        self: &Arc<Self>,
        key: Key,
        work: impl Future<Output = Option<List>> + Send + 'static,
    ) -> Option<List> {
        let mut wait = {
            let now = Instant::now();
            let mut state = self.lock();
            state.entries.retain(|row| {
                row.flight.is_some()
                    || (row.key.generation.strong_count() != 0
                        && row.key.network.strong_count() != 0
                        && now.duration_since(row.used) < STALE)
            });
            let existing = state.entries.iter().position(|row| row.key.matches(&key));
            let index = if let Some(index) = existing {
                index
            } else {
                if state.flights >= FLIGHTS {
                    return None;
                }
                if state.entries.len() >= ENTRIES {
                    let old = oldest(&state.entries)?;
                    state.entries.swap_remove(old);
                }
                state.entries.push(Entry {
                    key,
                    used: now,
                    list: None,
                    flight: None,
                });
                state.entries.len() - 1
            };
            let room = state.flights < FLIGHTS;
            let row = &mut state.entries[index];
            row.used = now;
            let mut stale = None;
            if let Some((at, list)) = &row.list {
                let age = now.duration_since(*at);
                if age < FRESH {
                    return Some(list.clone());
                }
                if age < STALE {
                    stale = Some(list.clone());
                } else {
                    row.list = None;
                }
            }
            let waiting = if let Some(waiting) = &row.flight {
                waiting.clone()
            } else if room {
                let (done, waiting) = watch::channel(FlightState::Running);
                row.flight = Some(waiting.clone());
                state.flights += 1;
                let flight = Flight {
                    cache: self.clone(),
                    done,
                    waiting: waiting.clone(),
                    result: None,
                };
                tokio::spawn(async move {
                    let mut flight = flight;
                    flight.result = work.await;
                });
                waiting
            } else {
                return stale;
            };
            if stale.is_some() {
                return stale;
            }
            waiting
        };
        let state =
            tokio::time::timeout(WAIT, wait.wait_for(|s| matches!(s, FlightState::Done(_))))
                .await
                .ok()?
                .ok()?;
        match &*state {
            FlightState::Running => None,
            FlightState::Done(value) => value.clone(),
        }
    }
}

fn oldest(entries: &[Entry]) -> Option<usize> {
    entries
        .iter()
        .enumerate()
        .filter(|(_, row)| row.flight.is_none())
        .min_by_key(|(_, row)| row.used)
        .map(|(i, _)| i)
}

struct Flight {
    cache: Arc<Cache>,
    done: watch::Sender<FlightState>,
    waiting: watch::Receiver<FlightState>,
    result: Option<List>,
}
impl Drop for Flight {
    fn drop(&mut self) {
        let mut state = self.cache.lock();
        state.flights -= 1;
        if let Some(row) = state.entries.iter_mut().find(|row| {
            row.flight
                .as_ref()
                .is_some_and(|rx| rx.same_channel(&self.waiting))
        }) {
            row.flight = None;
            if let Some(reply) = &self.result {
                // Only validated 2xx results reach this branch as cacheable.
                // A denial reaches the waiters, but is never kept in the cache.
                row.list = reply
                    .status
                    .is_success()
                    .then(|| (Instant::now(), reply.clone()));
            }
        }
        while state
            .entries
            .iter()
            .filter_map(|row| row.list.as_ref())
            .map(|(_, list)| charge(list))
            .sum::<usize>()
            > BYTES
        {
            let Some(row) = state
                .entries
                .iter_mut()
                .filter(|row| row.list.is_some())
                .min_by_key(|row| row.used)
            else {
                break;
            };
            row.list = None;
        }
        self.done
            .send_replace(FlightState::Done(self.result.take()));
    }
}

fn charge(list: &Buffered) -> usize {
    list.body.capacity()
        + list
            .headers
            .iter()
            .map(|(name, value)| name.as_str().len() + value.len())
            .sum::<usize>()
}
