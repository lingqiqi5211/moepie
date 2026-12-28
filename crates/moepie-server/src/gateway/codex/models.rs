//! The signed model list belongs to the exact checked Codex account.
#[cfg(test)]
#[path = "../../../../../tests/unit-rust/tests/assembly/codex_model_cache.rs"]
mod tests;

use super::{Checkout, Ready, VERSION};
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

type Prompts = HashMap<String, String>;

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
    list: Option<(Instant, Prompts)>,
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

    fn prompt(&self, model: &str) -> String {
        self.list
            .as_ref()
            .and_then(|(_, list)| list.get(model))
            .cloned()
            .unwrap_or_default()
    }
}

impl Cache {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) async fn prompt(self: &Arc<Self>, ready: &Ready, model: &str) -> (String, bool) {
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
                return (String::new(), false);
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
                let prompt = row.list.is_some().then(|| row.prompt(model));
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
                if let Some(prompt) = prompt {
                    return (prompt, false);
                }
                wait
            } else if row.list.is_some() {
                return (row.prompt(model), false);
            } else {
                row.pending.clone()
            }
        };
        let Some(wait) = wait.as_mut() else {
            return (String::new(), false);
        };
        let _ = tokio::time::timeout(WAIT, wait.wait_for(|done| *done)).await;
        let prompt = self
            .lock()
            .seats
            .get(&checkout.key)
            .filter(|row| row.matches(checkout))
            .map_or_else(String::new, |row| row.prompt(model));
        (prompt, true)
    }
}

struct Flight {
    cache: Arc<Cache>,
    key: AccountKey,
    channel: watch::Receiver<bool>,
    done: watch::Sender<bool>,
}
impl Flight {
    fn finish(self, outcome: Result<Option<Prompts>, Error>) {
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

async fn fetch(network: Network, request: reqwest::Request) -> Result<Option<Prompts>, Error> {
    let (status, body) = network.send_bounded(request, MAX_BODY).await?;
    match status {
        200 => parse(&body).map(Some).ok_or(Error::Network),
        401 | 403 => Ok(None),
        _ => Err(Error::Network),
    }
}

fn parse(body: &[u8]) -> Option<Prompts> {
    #[derive(serde::Deserialize)]
    struct List {
        models: Vec<Model>,
    }
    #[derive(serde::Deserialize)]
    struct Model {
        #[serde(default)]
        slug: String,
        #[serde(default)]
        base_instructions: Option<String>,
        #[serde(default)]
        model_messages: Option<Messages>,
    }
    #[derive(serde::Deserialize)]
    struct Messages {
        instructions_template: Option<String>,
    }
    let list: List = serde_json::from_slice(body).ok()?;
    Some(
        list.models
            .into_iter()
            .filter_map(|m| {
                let prompt = m
                    .model_messages
                    .and_then(|x| x.instructions_template)
                    .filter(|s| !s.is_empty())
                    .or(m.base_instructions)?;
                (!m.slug.is_empty() && !prompt.is_empty()).then_some((m.slug, prompt))
            })
            .collect(),
    )
}
