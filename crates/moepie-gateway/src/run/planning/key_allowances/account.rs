use super::{AccountKey, Arc, Frame, Gateway, Meter, ProviderSettings, Request, SeatRead, key};
use moepie_core::clock::Timestamp;
use moepie_core::{
    allowance::Allowance,
    quotas::{KeyClaim, StaleKey, key::account::Source},
};
use std::time::Duration;

impl Request {
    pub(super) fn account_plan(&self, p: &ProviderSettings, now: Timestamp) -> Allowance {
        let mut allowance = Allowance::default();
        if self
            .g
            .identity
            .as_ref()
            .is_some_and(|who| who.restricted() || who.limited())
        {
            return allowance;
        }
        let Some(source) = Source::of(p).filter(|src| !src.missing()) else {
            return allowance;
        };
        let services = self.g.services();
        let store = &services.quotas;
        let serial = self.frame.generation.serial;
        let seat = AccountKey {
            provider: p.id.clone(),
            id: source.cache_id(),
        };
        let ttl = Duration::from_secs(60);
        let mut current = false;
        let mut seen = 0;
        for row in store.located(now, Some(serial)) {
            let Some((id, tag)) = row.tag.split_once('/') else {
                continue;
            };
            if id != p.id
                || !source.matches_tag(tag)
                || !row.account_id.is_empty() && row.account_id != seat.id
            {
                continue;
            }
            seen += 1;
            if row.card.user.is_empty() {
                allowance
                    .limits
                    .extend(key::allowance(&row.card, now).limits);
            }
            current |= row
                .card
                .read_at
                .is_some_and(|at| at.checked_add(ttl).is_ok_and(|until| until > now));
        }
        if !current && !self.frame.generation.settings.quota_reads_asked {
            self.spawn_account_allowance(seat, &source.tag(), now, ttl);
        }
        if seen > 1 {
            allowance.limits.clear();
        }
        allowance
    }

    pub(super) fn stale_account_allowance(&self, p: &ProviderSettings, now: Timestamp) {
        if self
            .g
            .identity
            .as_ref()
            .is_some_and(|who| who.restricted() || who.limited())
        {
            return;
        }
        if let Some(source) = Source::of(p).filter(|src| !src.missing()) {
            let seat = AccountKey {
                provider: p.id.clone(),
                id: source.cache_id(),
            };
            self.spawn_account_allowance(seat, &source.tag(), now, Duration::ZERO);
        }
    }

    fn spawn_account_allowance(&self, seat: AccountKey, tag: &str, now: Timestamp, ttl: Duration) {
        let services = self.g.services();
        let Some(reader) = services.quota_reader.clone() else {
            return;
        };
        let target = (self.frame.generation.serial, &seat, tag);
        let pending = if ttl.is_zero() {
            services.quotas.stale_key(target, now)
        } else {
            services
                .quotas
                .key_route_claim(target, now, ttl)
                .map(StaleKey::Read)
        };
        let Some(pending) = pending else {
            return;
        };
        let g = self.g.clone();
        let frame = self.frame.clone();
        tokio::spawn(async move {
            let Some(claim) = pending.ready(now).await else {
                return;
            };
            let check = g.clone();
            let Ok(active) = tokio::task::spawn_blocking(move || check.pin()).await else {
                return;
            };
            if Arc::ptr_eq(&active.generation, &frame.generation) {
                read(g, frame, reader, seat, claim).await;
            }
        });
    }
}

async fn read(
    g: Gateway,
    frame: Arc<Frame>,
    reader: Arc<dyn crate::own::quotas::Reader>,
    seat: AccountKey,
    claim: KeyClaim,
) {
    let services = g.services();
    let attempt = services.quotas.begin_read(frame.generation.serial);
    let cards = reader.sample_account_plan(&frame, &seat, "").await;
    let gateway = g.clone();
    let Ok(active) = tokio::task::spawn_blocking(move || gateway.pin()).await else {
        return;
    };
    if !Arc::ptr_eq(&active.generation, &frame.generation) {
        return;
    }
    let now = services.clock.now();
    let empty = cards
        .as_ref()
        .is_ok_and(|rows| rows.iter().all(|(_, card)| card.windows.is_empty()));
    claim.complete(now, empty, || {
        for (tag, mut card) in cards.into_iter().flatten() {
            card.provider.clone_from(&seat.provider);
            Meter::Account(&seat, &tag).record(
                services,
                &frame,
                card,
                SeatRead {
                    attempt,
                    now,
                    allow_legacy: true,
                },
            );
        }
    });
}
