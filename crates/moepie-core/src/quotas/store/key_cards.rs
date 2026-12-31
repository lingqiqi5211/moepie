use super::{
    Card, Entry, KeyClaim, LocatedCard, SeatCard, SeatRead, Store, Timestamp, Write, lock,
};
use crate::accounts::AccountKey;
use std::{collections::BTreeSet, time::Duration};

impl Store {
    pub fn cards(&self, now: Timestamp) -> Vec<(String, Card)> {
        self.located(now, None)
            .into_iter()
            .map(|row| (row.tag, row.card))
            .collect()
    }

    pub fn located(&self, now: Timestamp, generation: Option<u64>) -> Vec<LocatedCard> {
        located(&lock(&self.state), now, generation)
    }

    /// For each wallet, the index of the first wallet with the same latest movement.
    pub fn balance_groups(&self, cards: &[&Card]) -> Vec<Option<usize>> {
        lock(&self.state).balances.groups(cards)
    }

    pub fn reconcile_seats(&self, cards: &mut [SeatCard<'_>]) -> BTreeSet<usize> {
        let (hidden, changed) = {
            let mut state = lock(&self.state);
            let (hidden, changed) = state.seat_matches.apply(cards);
            state.dirty_seat_matches |= changed;
            (hidden, changed)
        };
        if changed && let Some(wake) = &self.wake {
            let _ = wake.try_send(Write::Changed);
        }
        hidden
    }

    pub fn key_claim(
        &self,
        target: (u64, &AccountKey, &str),
        now: Timestamp,
        ttl: Duration,
    ) -> Option<KeyClaim> {
        self.key_claims.claim(target, now, (ttl, false))
    }

    pub fn key_route_claim(
        &self,
        target: (u64, &AccountKey, &str),
        now: Timestamp,
        ttl: Duration,
    ) -> Option<KeyClaim> {
        self.key_claims.claim(target, now, (ttl, true))
    }

    pub fn stale_key(
        &self,
        target: (u64, &AccountKey, &str),
        now: Timestamp,
    ) -> Option<super::claims::StaleKey> {
        self.key_claims.stale(target, now)
    }

    pub fn key_card(&self, seat: &AccountKey, tag: &str, now: Timestamp) -> Option<Card> {
        let key = format!("{}/{tag}", seat.provider);
        let state = lock(&self.state);
        let entry = state
            .seats
            .get(&(key.clone(), seat.id.clone()))
            .or_else(|| {
                state
                    .cards
                    .get(&key)
                    .filter(|entry| entry.account_id.is_empty() || entry.account_id == seat.id)
            })?;
        Some(entry.card(now, !state.live.contains_key(&key)))
    }

    pub fn observe_key(
        &self,
        (seat, tag): (&AccountKey, &str),
        quota: Card,
        context: SeatRead,
        share: f64,
    ) -> Option<super::Renewal> {
        self.note(
            super::Observation::Seat {
                id: &seat.id,
                tag: Some(tag),
                unique: true,
                attempt: context.attempt,
                fresh: true,
            },
            quota,
            context.now,
            Some(share),
        )
    }
}

fn located(state: &super::State, now: Timestamp, generation: Option<u64>) -> Vec<LocatedCard> {
    let mut out = Vec::new();
    let mut replaced = BTreeSet::new();
    let mut names = BTreeSet::new();
    for (seat, outcome) in &state.outcomes {
        if let Some(mut q) = generation.and_then(|g| outcome.fault_for(g)).cloned() {
            q.elapsed(q.read_at.or(q.as_of).unwrap_or(now), now);
            out.push(LocatedCard::new(&seat.0, &seat.1, q));
            replaced.insert(seat.clone());
            names.insert(seat.0.as_str());
        }
    }
    for (seat, entry) in &state.seats {
        if replaced.insert(seat.clone()) {
            out.push(LocatedCard::new(&seat.0, &seat.1, entry.card(now, false)));
        }
        names.insert(seat.0.as_str());
    }
    for (tag, entry) in &state.cards {
        let id = &entry.account_id;
        if !(replaced.contains(&(tag.clone(), id.clone()))
            || id.is_empty() && names.contains(tag.as_str()))
        {
            out.push(LocatedCard::new(
                tag,
                id,
                persisted(entry, state.live.get(tag), now),
            ));
        }
    }
    state.balances.project(&mut out, now);
    out
}

fn persisted(entry: &Entry, live: Option<&Timestamp>, now: Timestamp) -> Card {
    entry.card(now, live != Some(&entry.at))
}
