mod balances;
mod claims;
mod disk;
use disk::{Disk, writer};
mod key_cards;
mod seats;
pub use claims::{KeyClaim, StaleKey};
pub use seats::SeatCard;

use super::{
    Card, Failure, Window, daily,
    history::{History, Point, records_share, stale_vendor},
    key::Renewal,
    user_key,
};
use crate::{accounts::AccountKey, clock::Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::{Value, value::RawValue};
use std::{
    collections::BTreeMap,
    io,
    path::Path,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::{mpsc, oneshot},
    task::spawn_blocking,
};

type Cards = BTreeMap<String, Entry>;

#[derive(Clone, Serialize, Deserialize)]
struct Entry {
    #[serde(with = "super::time")]
    at: Timestamp,
    quota: Card,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    account_id: String,
    #[serde(
        default,
        deserialize_with = "super::null_default",
        skip_serializing_if = "Vec::is_empty"
    )]
    spans: Vec<Span>,
    #[serde(skip)]
    original: Option<Arc<RawValue>>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Span {
    #[serde(
        deserialize_with = "super::nonnegative",
        skip_serializing_if = "is_zero"
    )]
    span: u64,
    #[serde(skip_serializing_if = "String::is_empty")]
    model: String,
    #[serde(skip_serializing_if = "super::no")]
    aside: bool,
    #[serde(with = "super::optional_time", skip_serializing_if = "Option::is_none")]
    sampled: Option<Timestamp>,
}
fn is_zero(n: &u64) -> bool {
    *n == 0
}
impl Entry {
    fn new(at: Timestamp, quota: Card, account_id: String) -> Self {
        let spans = quota
            .windows
            .iter()
            .map(|w| Span {
                span: u64::try_from(w.span.as_nanos()).unwrap_or_default(),
                model: w.model.clone(),
                aside: w.aside,
                sampled: w.sampled,
            })
            .collect();
        Self {
            at,
            quota,
            account_id,
            spans,
            original: None,
        }
    }

    fn card(&self, now: Timestamp, kept: bool) -> Card {
        let mut card = self.quota.clone();
        for (win, span) in card.windows.iter_mut().zip(&self.spans) {
            win.span = Duration::from_nanos(span.span);
            win.model.clone_from(&span.model);
            win.aside = span.aside;
            win.sampled = span.sampled;
        }
        if kept {
            card.as_of = Some(self.at);
        }
        card.elapsed(card.read_at.unwrap_or(self.at), now);
        card
    }
}

#[derive(Default)]
struct State {
    cards: Cards,
    history: History,
    balances: balances::History,
    daily: daily::Journal,
    seat_matches: seats::Memo,
    live: BTreeMap<String, Timestamp>,
    seats: BTreeMap<SeatTag, Entry>,
    outcomes: BTreeMap<SeatTag, Outcome>,
    dirty_cards: bool,
    dirty_history: bool,
    dirty_balances: bool,
    dirty_seat_matches: bool,
}
type SeatTag = (String, String);

#[derive(Default)]
struct Outcome {
    latest: Option<ReadAttempt>,
    fault: Option<Fault>,
}

struct Fault {
    attempt: ReadAttempt,
    card: Card,
}

impl Outcome {
    fn fault_for(&self, generation: u64) -> Option<&Card> {
        self.fault
            .as_ref()
            .filter(|f| f.attempt.generation == generation)
            .map(|f| &f.card)
    }

    fn supersedes(&self, attempt: ReadAttempt) -> bool {
        self.latest.is_some_and(|last| last >= attempt)
            || self
                .fault
                .as_ref()
                .is_some_and(|f| f.attempt.generation > attempt.generation)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ReadAttempt {
    generation: u64,
    order: u64,
}

pub struct SeatRead {
    pub attempt: ReadAttempt,
    pub now: Timestamp,
    pub allow_legacy: bool,
}

pub struct LocatedCard {
    pub tag: String,
    pub account_id: String,
    pub card: Card,
}
impl LocatedCard {
    fn new(tag: &str, account_id: &str, card: Card) -> Self {
        Self {
            tag: tag.to_owned(),
            account_id: account_id.to_owned(),
            card,
        }
    }
}

type Shared = Arc<Mutex<State>>;
fn lock(state: &Shared) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(|e| e.into_inner())
}

enum Observation<'a> {
    Tag(&'a str),
    Seat {
        id: &'a str,
        tag: Option<&'a str>,
        unique: bool,
        attempt: ReadAttempt,
        fresh: bool,
    },
}

impl State {
    fn accept(
        &mut self,
        seat: Option<&SeatTag>,
        observed: Observation<'_>,
        kept: bool,
    ) -> Option<bool> {
        let (Some(seat), Observation::Seat { attempt, fresh, .. }) = (seat, observed) else {
            return Some(false);
        };
        let fresh = fresh && !kept;
        if self
            .outcomes
            .get(seat)
            .is_some_and(|old| old.supersedes(attempt) || !fresh && old.fault.is_some())
        {
            return None;
        }
        if fresh {
            self.outcomes.insert(
                seat.clone(),
                Outcome {
                    latest: Some(attempt),
                    fault: None,
                },
            );
        }
        Some(fresh)
    }
}

enum Write {
    Changed,
    Finish(oneshot::Sender<io::Result<()>>),
}

/// The lock covers in-memory state only. One writer replaces files outside it.
#[derive(Default)]
pub struct Store {
    state: Shared,
    wake: Option<mpsc::Sender<Write>>,
    order: AtomicU64,
    key_claims: claims::Gate,
    subscription_claims: claims::Gate,
}
impl Store {
    pub async fn open(root: &Path, now: Timestamp) -> io::Result<Self> {
        Self::open_in(root, now, crate::clock::TimeZone::system()).await
    }

    pub async fn open_in(
        root: &Path,
        now: Timestamp,
        zone: crate::clock::TimeZone,
    ) -> io::Result<Self> {
        let dir = root.to_owned();
        let (state, disk) = spawn_blocking(move || Disk::open(dir, now, zone)).await?;
        let state = Arc::new(Mutex::new(state));
        let (wake, receive) = mpsc::channel(1);
        tokio::spawn(writer(disk, state.clone(), receive));
        Ok(Self {
            state,
            wake: Some(wake),
            order: AtomicU64::default(),
            key_claims: Default::default(),
            subscription_claims: Default::default(),
        })
    }

    /// Copy only requested lines. Never retain the state lock during ledger IO.
    pub(super) fn window_history<'a>(
        &self,
        cards: impl Iterator<Item = &'a Card>,
    ) -> BTreeMap<String, super::history::Lines> {
        let tags: std::collections::BTreeSet<_> = cards
            .map(|card| format!("{}|{}", card.provider, user_key(&card.user)))
            .collect();
        let state = lock(&self.state);
        tags.into_iter()
            .filter_map(|tag| {
                let lines = state.history.lines.get(&tag)?;
                Some((tag, lines.clone()))
            })
            .collect()
    }

    /// Attach the private ledger only after matching an unambiguous subscription.
    pub fn project_daily(&self, card: &mut Card, owner: &str, at: Timestamp) {
        lock(&self.state).daily.project(card, owner, at);
    }

    pub fn history(
        &self,
        since: Timestamp,
        provider: &str,
        user: &str,
        now: Timestamp,
    ) -> Vec<Value> {
        lock(&self.state).history.query(since, provider, user, now)
    }

    /// A failed or deferred read does not erase the last good card. The caller
    /// supplies only normalized public data and a credential-free cache identity.
    pub fn observe(&self, tag: &str, quota: Card, now: Timestamp) {
        self.note(Observation::Tag(tag), quota, now, None);
    }

    /// Order overlapping attempts without using the vendor or wall clock.
    pub fn begin_read(&self, generation: u64) -> ReadAttempt {
        ReadAttempt {
            generation,
            order: self.order.fetch_add(1, Ordering::Relaxed),
        }
    }

    pub fn cached_subscription(&self, generation: u64, seat: &AccountKey) -> Option<KeyClaim> {
        self.subscription_claims.cached((generation, seat, ""))
    }

    pub fn claim_subscription(
        &self,
        generation: u64,
        seat: &AccountKey,
        now: Timestamp,
    ) -> Option<KeyClaim> {
        self.subscription_claims.claim(
            (generation, seat, ""),
            now,
            (std::time::Duration::ZERO, false),
        )
    }

    pub fn stale_subscription(
        &self,
        generation: u64,
        seat: &AccountKey,
        now: Timestamp,
    ) -> Option<StaleKey> {
        self.subscription_claims.stale((generation, seat, ""), now)
    }

    pub fn observe_seat(&self, seat: &AccountKey, quota: Card, fresh: bool, context: SeatRead) {
        self.note(
            Observation::Seat {
                id: &seat.id,
                tag: None,
                unique: context.allow_legacy,
                attempt: context.attempt,
                fresh,
            },
            quota,
            context.now,
            None,
        );
    }

    pub fn fail(&self, seat: &AccountKey, card: Card, reason: Failure, context: SeatRead) {
        self.fail_at((seat, None), card, reason, context);
    }

    pub fn fail_at(
        &self,
        (seat, tag): (&AccountKey, Option<&str>),
        mut card: Card,
        reason: Failure,
        context: SeatRead,
    ) {
        let name = format!("{}/{}", seat.provider, user_key(tag.unwrap_or(&card.user)));
        let key = (name.clone(), seat.id.clone());
        let mut state = lock(&self.state);
        let attempt = context.attempt;
        if state.outcomes.get(&key).is_some_and(|old| {
            old.supersedes(attempt)
                || reason == Failure::Deferred && old.fault_for(attempt.generation).is_some()
        }) {
            return;
        }
        let last_good = state.seats.get(&key).or_else(|| {
            state.cards.get(&name).filter(|entry| {
                entry.account_id == seat.id || context.allow_legacy && entry.account_id.is_empty()
            })
        });
        if reason.fallback()
            && let Some(entry) = last_good
        {
            card = entry.card(context.now, true);
            card.read_deferred = reason == Failure::Deferred;
        } else {
            card.error = reason.message().into();
            card.plugin_error = reason == Failure::Plugin;
        }
        let outcome = state.outcomes.entry(key).or_default();
        // A busy worker did not make a newer observation. It must be able to
        // finish the read it was holding while the second caller was deferred.
        if reason != Failure::Deferred {
            outcome.latest = Some(attempt);
        }
        outcome.fault = Some(Fault { attempt, card });
    }

    fn note(
        &self,
        observed: Observation<'_>,
        mut quota: Card,
        now: Timestamp,
        share: Option<f64>,
    ) -> Option<Renewal> {
        if quota.provider.is_empty() || !quota.error.is_empty() || !quota.from.is_empty() {
            return None;
        }
        let kept = quota.as_of.is_some();
        quota.ephemeral |= kept || quota.windows.is_empty() && quota.balance.is_empty();
        let (tag, account_id, unique) = match observed {
            Observation::Tag(tag) if !tag.is_empty() => (tag, "", true),
            Observation::Tag(_) => (quota.user.as_str(), "", true),
            Observation::Seat {
                id, tag, unique, ..
            } => (tag.unwrap_or(&quota.user), id, unique),
        };
        let key = format!("{}/{}", quota.provider, user_key(tag));
        let at = quota.read_at.filter(|t| *t <= now).unwrap_or(now);
        quota.read_at = Some(at);
        let seat = (!account_id.is_empty()).then(|| (key.clone(), account_id.to_owned()));
        let mut state = lock(&self.state);
        let fresh = state.accept(seat.as_ref(), observed, kept)?;
        let previous = seat
            .as_ref()
            .and_then(|seat| state.seats.get(seat))
            .or_else(|| {
                state.cards.get(&key).filter(|entry| {
                    entry.account_id == account_id || unique && entry.account_id.is_empty()
                })
            });
        if previous
            .is_some_and(|p| p.at > at || !fresh && p.at == at && p.quota.as_of.is_some() == kept)
        {
            return None;
        }
        // Legacy history is keyed by name, so it cannot identify either of two namesakes.
        let history = unique.then_some(&state.history);
        let stale = keep_current(&mut quota, previous, history, now);
        if stale.iter().all(|x| *x)
            && !stale.is_empty()
            && previous.is_some_and(|prior| {
                quota.windows.iter().all(|w| {
                    prior.quota.windows.iter().any(|old| {
                        same_window(w, old) && w.resets_at == old.resets_at && w.used == old.used
                    })
                })
            })
        {
            return None;
        }
        for win in &mut quota.windows {
            win.resets_at = win.absolute_reset(now);
            win.reset_secs = 0;
        }
        // Compare accepted samples at their read times. A display projection at
        // `now` would already have erased the expired window and its reset.
        let renewal = share
            .zip(previous)
            .filter(|_| fresh)
            .and_then(|(share, old)| {
                Renewal::between(&old.card(old.at, false), old.at, &quota, at, share)
            });
        if !kept {
            state.dirty_history |= state.history.note(&quota, now, &stale);
            state.dirty_balances |= state.balances.note(&quota, now);
        }
        if self.wake.is_some() && fresh && unique && share.is_none() && !stale.contains(&true) {
            state.daily.note(&quota, account_id, at);
        }
        let persist = !quota.ephemeral && state.cards.get(&key).is_none_or(|old| at >= old.at);
        let entry = Entry::new(at, quota, account_id.to_owned());
        if persist {
            state.cards.insert(key.clone(), entry.clone());
            state.live.insert(key, at);
            state.dirty_cards = true;
        }
        if let Some(seat) = seat {
            state.seats.insert(seat, entry);
        }
        if let Some(wake) = &self.wake {
            let _ = wake.try_send(Write::Changed);
        }
        renewal
    }

    pub async fn shutdown(&self) -> io::Result<()> {
        let Some(wake) = &self.wake else {
            return Ok(());
        };
        let (send, receive) = oneshot::channel();
        let stopped = || io::Error::other("quota writer stopped");
        wake.send(Write::Finish(send))
            .await
            .map_err(|_| stopped())?;
        receive.await.map_err(|_| stopped())?
    }
}

fn same_window(a: &Window, b: &Window) -> bool {
    a.name == b.name && a.pool == b.pool && a.family == b.family && a.model == b.model
}

fn same_bucket(family: &Window, pool: &Window) -> bool {
    !family.family.is_empty()
        && pool.family.is_empty()
        && !family.pool.is_empty()
        && family.pool == pool.pool
        && family.used == pool.used
        && family.named_span() == pool.named_span()
        && family.resets_at == pool.resets_at
}

fn apply_window(window: &mut Window, point: Point) {
    window.used = 100.0 - point.left;
    window.resets_at = point.resets_at;
    window.reset_secs = 0;
    window.starts_at = None;
    window.sampled = Some(point.at);
}

fn keep_current(
    card: &mut Card,
    previous: Option<&Entry>,
    history: Option<&History>,
    now: Timestamp,
) -> Vec<bool> {
    let mut stale = vec![false; card.windows.len()];
    if !stale_vendor(&card.provider) {
        return stale;
    }
    let at = card.read_at.unwrap_or(now);
    let before = previous.map(|entry| (entry.at, entry.card(entry.at, false)));
    let reported = card.windows.clone();
    for (idx, win) in reported.iter().enumerate() {
        if stale[idx] || !records_share(win) {
            continue;
        }
        let cached = before.as_ref().and_then(|(at, card)| {
            let old = card.windows.iter().find(|w| same_window(w, win))?;
            let read = old.sampled.unwrap_or(*at);
            Some(Point::of(old, read, read))
        });
        let point = Point::of(win, at, now);
        let newest = cached
            .into_iter()
            .chain(history.and_then(|h| h.latest(card, win)))
            .max_by_key(|newest| newest.at)
            .filter(|newest| point.stale_after(*newest));
        let Some(newest) = newest else { continue };
        apply_window(&mut card.windows[idx], newest);
        stale[idx] = true;
        for (family, _) in reported
            .iter()
            .enumerate()
            .filter(|(_, w)| same_bucket(w, win))
        {
            apply_window(&mut card.windows[family], newest);
            stale[family] = true;
        }
    }
    stale
}

pub(super) type RawMap = BTreeMap<String, Box<RawValue>>;
