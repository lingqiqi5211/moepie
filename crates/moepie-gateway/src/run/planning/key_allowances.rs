mod account;

use super::*;
use crate::own::quotas::Meter;
use moepie_core::{
    accounts::AccountKey,
    providers::{ProviderKey, ProviderSettings},
    quotas::{KeyClaim, SeatRead, StaleKey, key},
};
use std::sync::Arc;

impl Request {
    pub(super) fn key_allowances(&mut self, models: &HashMap<String, HashSet<String>>) {
        let now = self.now();
        let generation = &self.frame.generation;
        let services = self.g.services();
        let asked = generation.settings.quota_reads_asked;
        if services.quota_reader.is_none() {
            return;
        }
        for (provider, models) in models {
            let Some(p) = generation.providers.get(provider).filter(|p| {
                p.enabled
                    && !p.is_remote()
                    && !p.account_only
                    && !self.readings.accounts.contains_key(provider)
                    && !self.readings.unavailable_accounts.contains(provider)
                    && generation
                        .settings
                        .provider_off_until
                        .get(provider)
                        .is_none_or(|at| *at <= now)
            }) else {
                continue;
            };
            let account_plan = self.account_plan(p, now);
            for k in p.enabled_keys(now) {
                if self
                    .g
                    .identity
                    .as_ref()
                    .is_some_and(|who| !who.allows_account(provider, &k.id))
                    || !models.iter().any(|model| {
                        let qualified = format!("{provider}/{model}");
                        let own = generation
                            .groups
                            .lookup(&qualified)
                            .map_or(model, |e| &e.original);
                        !plan::barred(&k.models, model, own)
                    })
                {
                    continue;
                }
                let seat = AccountKey {
                    provider: provider.clone(),
                    id: k.id.clone(),
                };
                let owner = key::key_owner(p, k, now);
                let mut allowance = account_plan.clone();
                for kind in key::Kind::ALL {
                    let Ok(Some(source)) = key::Source::of(p, k, kind) else {
                        continue;
                    };
                    if !source.has_allowance() || !self.key_owner_allowed(p, k, kind, now) {
                        continue;
                    }
                    let tag = key::key_tag(kind, k);
                    let old = services
                        .quotas
                        .key_card(&seat, &tag, now)
                        .filter(|card| card.user == owner.legacy_user);
                    if let Some(old) = &old {
                        allowance.limits.extend(key::allowance(old, now).limits);
                    }
                    let span = Duration::from_secs(60);
                    if asked
                        || old
                            .as_ref()
                            .and_then(|c| c.read_at)
                            .is_some_and(|t| t.checked_add(span).is_ok_and(|at| at > now))
                    {
                        continue;
                    }
                    self.spawn_key_allowance((p, k), kind, now, span);
                }
                if !allowance.limits.is_empty() {
                    self.readings
                        .allowances
                        .insert(format!("{provider}#{}", k.id), allowance);
                }
            }
        }
    }

    pub(in crate::run) fn stale_key_allowance(&self, id: &str, candidate: &str, now: Timestamp) {
        let Some(p) = self
            .frame
            .generation
            .providers
            .get(id)
            .filter(|p| !p.is_remote())
        else {
            return;
        };
        self.stale_account_allowance(p, now);
        let Some(k) = p.enabled_keys(now).find(|k| k.id == candidate) else {
            return;
        };
        for kind in key::Kind::ALL {
            if self.key_owner_allowed(p, k, kind, now)
                && key::Source::of(p, k, kind).is_ok_and(|s| s.is_some_and(|s| s.has_allowance()))
            {
                self.spawn_key_allowance((p, k), kind, now, Duration::ZERO);
            }
        }
    }

    fn key_owner_allowed(
        &self,
        p: &ProviderSettings,
        k: &ProviderKey,
        kind: key::Kind,
        now: Timestamp,
    ) -> bool {
        self.g.identity.as_ref().is_none_or(|who| {
            key::reading_owners(p, k, kind, now)
                .iter()
                .all(|id| who.allows_account(&p.id, id))
        })
    }

    fn spawn_key_allowance(
        &self,
        (p, k): (&ProviderSettings, &ProviderKey),
        kind: key::Kind,
        now: Timestamp,
        ttl: Duration,
    ) {
        let services = self.g.services();
        let Some(reader) = services.quota_reader.clone() else {
            return;
        };
        let seat = AccountKey {
            provider: p.id.clone(),
            id: k.id.clone(),
        };
        let tag = key::key_tag(kind, k);
        let target = (self.frame.generation.serial, &seat, tag.as_str());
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
        let job = Job {
            seat,
            tag,
            kind,
            user: key::key_owner(p, k, now).legacy_user,
            account_plan: self
                .g
                .identity
                .as_ref()
                .is_none_or(|who| !who.limited() && !who.restricted())
                && p.enabled_keys(now).nth(1).is_none(),
        };
        let gateway = self.g.clone();
        let frame = self.frame.clone();
        tokio::spawn(async move {
            let Some(claim) = pending.ready(now).await else {
                return;
            };
            let check = gateway.clone();
            let Ok(active) = tokio::task::spawn_blocking(move || check.pin()).await else {
                return;
            };
            if Arc::ptr_eq(&active.generation, &frame.generation) {
                job.read(gateway, frame, reader, claim).await;
            }
        });
    }
}

struct Job {
    seat: AccountKey,
    tag: String,
    kind: key::Kind,
    user: String,
    account_plan: bool,
}

impl Job {
    async fn read(
        self,
        g: Gateway,
        frame: Arc<Frame>,
        reader: Arc<dyn crate::own::quotas::Reader>,
        claim: KeyClaim,
    ) {
        let services = g.services();
        let store = &services.quotas;
        let attempt = store.begin_read(frame.generation.serial);
        let old = store.key_card(&self.seat, &self.tag, services.clock.now());
        let result = reader
            .sample_key(&frame, &self.seat, self.kind, self.account_plan)
            .await;
        let gateway = g.clone();
        let Ok(active) = tokio::task::spawn_blocking(move || gateway.pin()).await else {
            return;
        };
        if !Arc::ptr_eq(&active.generation, &frame.generation) {
            return;
        }
        let now = services.clock.now();
        let empty = matches!(&result, Ok(None))
            || result
                .as_ref()
                .is_ok_and(|row| row.as_ref().is_some_and(|card| card.windows.is_empty()));
        claim.complete(now, empty, || {
            if let Ok(card) = result {
                let card = card.or_else(|| {
                    old.map(|mut previous| {
                        previous.windows.clear();
                        previous.read_at = Some(now);
                        previous
                    })
                });
                if let Some(mut card) = card {
                    card.provider.clone_from(&self.seat.provider);
                    card.user = self.user;
                    Meter::Key(&self.seat, &self.tag).record(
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
            }
        });
    }
}
