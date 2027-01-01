//! The signed model list belongs to the exact checked Codex account.
#[cfg(test)]
#[path = "../../../../../tests/unit-rust/tests/assembly/codex_model_cache.rs"]
mod tests;

use super::{Checkout, Ready, Ultra, VERSION};
use crate::signin::Network;
use moepie_core::{
    accounts::{AccountKey, Snapshot},
    logins::{Error, Observed},
};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, Weak},
    time::Duration,
};
use tokio::{sync::watch, time::Instant};

const WAIT: Duration = Duration::from_secs(3);
const FRESH: Duration = Duration::from_secs(60);
const STALE: Duration = Duration::from_secs(60 * 60);
const SEATS: usize = 16;
const IN_FLIGHT: usize = 4;
const MAX_BODY: usize = 4 << 20;

struct Models {
    by_slug: HashMap<String, Model>,
    advertised_tiers: bool,
}

struct Model {
    prompt: String,
    ultra: bool,
}

#[derive(Default)]
pub(super) struct Selection {
    pub prompt: String,
    pub ultra: Ultra,
}

#[derive(Default)]
pub(super) struct Cache(Mutex<State>);
#[derive(Default)]
struct State {
    seats: HashMap<AccountKey, Entry>,
    flights: usize,
}

struct Entry {
    snapshot: Weak<Snapshot>,
    observed: Observed,
    access_only: bool,
    checked_at: Instant,
    used: Instant,
    attempted: Option<Instant>,
    pending: Option<watch::Receiver<bool>>,
    list: Option<(Instant, Models)>,
}
impl Entry {
    fn new(checkout: &Checkout, now: Instant) -> Self {
        Self {
            snapshot: checkout.snapshot.clone(),
            observed: checkout.observed.clone(),
            access_only: checkout.access_only,
            checked_at: checkout.checked_at,
            used: now,
            attempted: None,
            pending: None,
            list: None,
        }
    }

    fn matches(&self, checkout: &Checkout) -> bool {
        self.snapshot.ptr_eq(&checkout.snapshot)
            && self.observed == checkout.observed
            && self.access_only == checkout.access_only
    }

    fn models(&self) -> Option<&Models> {
        let (at, list) = self.list.as_ref()?;
        (at.elapsed() < STALE).then_some(list)
    }

    fn ultra(&self, slug: &str) -> Ultra {
        let Some(list) = self.models().filter(|list| list.advertised_tiers) else {
            return Ultra::Unknown;
        };
        match list.by_slug.get(slug) {
            Some(model) if model.ultra => Ultra::Supported,
            Some(_) => Ultra::Unsupported,
            None => Ultra::Unknown,
        }
    }

    fn selection(&self, slug: &str) -> Selection {
        Selection {
            prompt: self
                .list
                .as_ref()
                .and_then(|(_, list)| list.by_slug.get(slug))
                .map(|model| model.prompt.clone())
                .unwrap_or_default(),
            ultra: self.ultra(slug),
        }
    }
}

impl Cache {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn ultra(&self, key: &AccountKey, snapshot: &Arc<Snapshot>, slug: &str) -> Ultra {
        let Some(seat) = snapshot.codex_credentials.get(key) else {
            return Ultra::Unknown;
        };
        self.lock()
            .seats
            .get(key)
            .filter(|row| {
                row.snapshot.ptr_eq(&Arc::downgrade(snapshot))
                    && row.observed == seat.observed
                    && row.access_only == seat.access_only
            })
            .map_or(Ultra::Unknown, |row| row.ultra(slug))
    }

    pub(super) async fn selection(
        self: &Arc<Self>,
        ready: &Ready,
        model: &str,
    ) -> (Selection, bool) {
        let checkout = &ready.checkout;
        let mut wait = {
            let now = Instant::now();
            let mut state = self.lock();
            let full = state.flights >= IN_FLIGHT;
            if !state.seats.contains_key(&checkout.key)
                && state.seats.len() >= SEATS
                && let Some(old) = state
                    .seats
                    .iter()
                    .min_by_key(|(_, row)| row.used)
                    .map(|(key, _)| key.clone())
            {
                state.seats.remove(&old);
            }
            let row = state
                .seats
                .entry(checkout.key.clone())
                .or_insert_with(|| Entry::new(checkout, now));
            if row.checked_at > checkout.checked_at {
                return (Selection::default(), false);
            }
            if !row.matches(checkout) {
                *row = Entry::new(checkout, now);
            }
            row.checked_at = checkout.checked_at;
            row.used = now;
            if row
                .list
                .as_ref()
                .is_some_and(|(at, _)| now.duration_since(*at) >= STALE)
            {
                row.list = None;
            }
            if !full
                && row.pending.is_none()
                && row
                    .attempted
                    .is_none_or(|at| now.duration_since(at) >= FRESH)
                && let Ok(request) = ready.get(&format!(
                    "{}/models?client_version={VERSION}",
                    moepie_protocol::vendor::CODEX_BASE
                ))
            {
                let (done, waiting) = watch::channel(false);
                row.attempted = Some(now);
                row.pending = Some(waiting.clone());
                let known = row.list.is_some().then(|| row.selection(model));
                let wait = row.pending.clone();
                state.flights += 1;
                let flight = Flight {
                    cache: self.clone(),
                    key: checkout.key.clone(),
                    channel: waiting,
                    done,
                };
                let network = ready.network.clone();
                tokio::spawn(async move { flight.finish(fetch(network, request).await) });
                if let Some(known) = known {
                    return (known, false);
                }
                wait
            } else if row.list.is_some() {
                return (row.selection(model), false);
            } else {
                row.pending.clone()
            }
        };
        let Some(wait) = wait.as_mut() else {
            return (Selection::default(), false);
        };
        let _ = tokio::time::timeout(WAIT, wait.wait_for(|done| *done)).await;
        let known = self
            .lock()
            .seats
            .get(&checkout.key)
            .filter(|row| row.matches(checkout))
            .map(|row| row.selection(model))
            .unwrap_or_default();
        (known, true)
    }
}

struct Flight {
    cache: Arc<Cache>,
    key: AccountKey,
    channel: watch::Receiver<bool>,
    done: watch::Sender<bool>,
}
impl Flight {
    fn finish(self, outcome: Result<Option<Models>, Error>) {
        let mut state = self.cache.lock();
        if let Some(row) = state.seats.get_mut(&self.key)
            && row
                .pending
                .as_ref()
                .is_some_and(|rx| self.channel.same_channel(rx))
            && let Ok(list) = outcome
        {
            if list.is_none() {
                row.attempted = None;
            }
            row.list = list.map(|list| (Instant::now(), list));
        }
    }
}
impl Drop for Flight {
    fn drop(&mut self) {
        let mut state = self.cache.lock();
        if let Some(row) = state.seats.get_mut(&self.key)
            && row
                .pending
                .as_ref()
                .is_some_and(|rx| self.channel.same_channel(rx))
        {
            row.pending = None;
        }
        state.flights -= 1;
        self.done.send_replace(true);
    }
}

async fn fetch(network: Network, request: reqwest::Request) -> Result<Option<Models>, Error> {
    let (status, body) = network.send_bounded(request, MAX_BODY).await?;
    match status {
        200 => parse(&body).map(Some).ok_or(Error::Network),
        401 | 403 => Ok(None),
        _ => Err(Error::Network),
    }
}

fn parse(body: &[u8]) -> Option<Models> {
    #[derive(serde::Deserialize)]
    struct List {
        models: Vec<Listed>,
    }
    #[derive(serde::Deserialize)]
    struct Listed {
        #[serde(default)]
        slug: String,
        base_instructions: Option<String>,
        model_messages: Option<Messages>,
        #[serde(default)]
        service_tiers: serde_json::Value,
    }
    #[derive(serde::Deserialize)]
    struct Messages {
        instructions_template: Option<String>,
    }
    let list: List = serde_json::from_slice(body).ok()?;
    let mut advertised_tiers = false;
    let by_slug = list
        .models
        .into_iter()
        .filter(|m| !m.slug.is_empty())
        .map(|m| {
            let mut ids = m
                .service_tiers
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|tier| tier["id"].as_str());
            advertised_tiers |= ids.clone().any(|id| !id.is_empty());
            let ultra = ids.any(|id| id == "ultrafast");
            let prompt = m
                .model_messages
                .and_then(|x| x.instructions_template)
                .filter(|s| !s.is_empty())
                .or(m.base_instructions)
                .unwrap_or_default();
            (m.slug, Model { prompt, ultra })
        })
        .collect();
    Some(Models {
        by_slug,
        advertised_tiers,
    })
}
