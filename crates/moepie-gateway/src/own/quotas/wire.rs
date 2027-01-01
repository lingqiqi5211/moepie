#[path = "wire/account_plan.rs"]
mod account_plan;
#[path = "wire/local.rs"]
mod local;
#[path = "wire/stale.rs"]
pub(super) mod stale;

use super::{Input, catalog, quotas, unavailable};
use crate::{
    Services,
    live::Frame,
    own::{
        Call,
        quotas::{Read, Reader, Reading, Request, cached::Cached, wallets::Groups},
    },
};
use axum::{http::Method, response::Response};
use futures_util::{StreamExt, stream};
use moepie_core::{
    accounts::AccountKey,
    clock::Timestamp,
    quotas::{Card, Failure, ReadAttempt, SeatRead, Store, key, user_key},
};
use std::{collections::HashSet, sync::Arc, time::Duration};
use tokio::time::{Instant, timeout_at};

impl Input {
    pub(super) async fn quotas(self) -> Response {
        let request = axum::http::Request::from_parts(self.parts, &[][..]);
        let call = Call::authenticated(&request, &self.caller);
        if let Err(reply) = quotas::authorize(call) {
            return *reply;
        }
        let gateway = self.host.gateway.clone();
        let Ok(frame) = tokio::task::spawn_blocking(move || gateway.pin()).await else {
            return unavailable();
        };
        let services = self.host.gateway.services();
        let readings = frame
            .account_readings(services.accounts.as_deref(), self.now)
            .await
            .unwrap_or_default();
        let source = Cached {
            frame: &frame,
            accounts: &readings,
            store: &services.quotas,
            now: self.now,
            ledger: None,
            peers: &[],
            unrestricted: call.held().is_none(),
            pending: Default::default(),
        };
        let refresh = request.method() == Method::POST;
        let live_report = request.uri().path() == "/v1/magpie/quotas" && call.query("kept") != "1";
        let mode = if refresh {
            Request::Refresh
        } else if live_report {
            Request::automatic(&frame)
        } else {
            Request::Cached
        };
        let (targets, cloud_targets) = match select(call, &source, mode, &self.host.cooldown) {
            Ok(selected) => selected,
            Err(response) => return *response,
        };
        let reader = services
            .quota_reader
            .as_deref()
            .filter(|_| !targets.is_empty() || !cloud_targets.is_empty());
        let peers = live_report && call.held().is_none();
        let report = request.uri().path() == "/v1/magpie/quotas" && call.held().is_none();
        if !report && reader.is_none() {
            return respond(call, &source, refresh, services);
        }
        let (samples, cloud) = collect_readings(
            reader,
            &frame,
            &services.quotas,
            (targets, cloud_targets),
            (mode, self.now),
        )
        .await;
        let peers = if peers {
            services.peer_quotas.read(&frame, self.now).await
        } else {
            Vec::new()
        };
        let gateway = self.host.gateway.clone();
        let Ok(active) = tokio::task::spawn_blocking(move || gateway.pin()).await else {
            return unavailable();
        };
        let now = services.clock.now();
        let current = Arc::ptr_eq(&frame.generation, &active.generation);
        let (frame, readings) = if current {
            for sample in samples {
                sample.commit(services, &frame, now);
            }
            for sample in cloud {
                sample.commit(services, &frame, now);
            }
            (frame, readings)
        } else {
            let readings = active
                .account_readings(services.accounts.as_deref(), now)
                .await
                .unwrap_or_default();
            (active, readings)
        };
        let caller = self.caller;
        let gateway = self.host.gateway.clone();
        super::blocking(move || {
            let services = gateway.services();
            let call = Call::authenticated(&request, &caller);
            let source = Cached {
                frame: &frame,
                accounts: &readings,
                store: &services.quotas,
                ledger: services.quota_ledger.as_deref(),
                now,
                peers: if current { &peers } else { &[] },
                unrestricted: call.held().is_none(),
                pending: Default::default(),
            };
            respond(call, &source, refresh, services)
        })
        .await
    }
}

fn respond(call: Call<'_>, source: &Cached<'_>, refresh: bool, services: &Services) -> Response {
    catalog::with_readings(source.frame, source.now, source.accounts, |inv| {
        if refresh {
            match quotas::scope(call, inv) {
                Ok(scope) => scope.reply(source, Read::Cards, Some((services, source.now))),
                Err(reply) => *reply,
            }
        } else {
            quotas::read(call, inv, source, source.now, Some(services))
        }
    })
}

fn select(
    call: Call<'_>,
    source: &Cached<'_>,
    mode: Request,
    gap: &quotas::Cooldown,
) -> Result<(Vec<Target>, Vec<account_plan::Target>), Box<Response>> {
    catalog::with_readings(source.frame, source.now, source.accounts, |inv| {
        let scope = quotas::scope(call, inv)?;
        let path = call.request.uri().path();
        let selection = if matches!(mode, Request::Refresh) {
            quotas::prepare_refresh(call, &scope, source, Instant::now(), gap)?;
            source.pending.take()
        } else if matches!(path, "/v1/magpie/quotas" | "/v1/magpie/quotas/cards") {
            vec![(String::new(), String::new())]
        } else {
            Vec::new()
        };
        let mut picks = targets(source, &scope, &selection);
        let mut cloud = Vec::new();
        if matches!(path, "/v1/magpie/quotas" | "/v1/magpie/quotas/refresh")
            && !matches!(mode, Request::Cached)
        {
            let requested = (call.query("provider"), call.query("user"));
            cloud = account_plan::targets(source, &scope, &requested, mode, gap);
            picks.extend(key_targets(source, &scope, &requested, mode, gap));
        }
        Ok((picks, cloud))
    })
}

struct Target {
    seat: AccountKey,
    user: String,
    allow_legacy: bool,
    key: Option<KeyTarget>,
}

struct KeyTarget {
    kind: key::Kind,
    tag: String,
    sure: bool,
    account_plan: bool,
}

struct Sample(
    Target,
    ReadAttempt,
    Result<Reading, Failure>,
    Option<moepie_core::quotas::KeyClaim>,
);
impl Sample {
    fn commit(self, services: &Services, frame: &Frame, now: Timestamp) {
        let Self(target, attempt, outcome, claim) = self;
        let empty = outcome.as_ref().is_ok_and(|reading| match reading {
            Reading::Fresh(card) | Reading::Cached(card) => card.windows.is_empty(),
        });
        let subscription = target.key.is_none() && outcome.is_ok();
        let fresh = matches!(&outcome, Ok(Reading::Fresh(card)) if card.as_of.is_none());
        let commit = || Self::apply(target, attempt, outcome, services, (frame, now));
        match claim {
            Some(claim) if subscription => claim.publish_subscription(fresh, commit),
            Some(claim) => claim.complete(now, empty, commit),
            None => commit(),
        }
    }

    fn apply(
        target: Target,
        attempt: ReadAttempt,
        outcome: Result<Reading, Failure>,
        services: &Services,
        (frame, now): (&Frame, Timestamp),
    ) {
        let store = &services.quotas;
        let Target {
            seat,
            user,
            allow_legacy,
            key,
        } = target;
        let name = |card: &mut Card| {
            card.provider.clone_from(&seat.provider);
            card.user.clone_from(&user);
        };
        let context = SeatRead {
            attempt,
            now,
            allow_legacy,
        };
        match outcome {
            Ok(reading) => {
                let (mut card, fresh) = match reading {
                    Reading::Fresh(card) => (card, true),
                    Reading::Cached(card) => (card, false),
                };
                name(&mut card);
                if let Some(key) = key {
                    quotas::Meter::Key(&seat, &key.tag).record(services, frame, card, context);
                } else {
                    store.observe_seat(&seat, card, fresh, context);
                }
            }
            Err(reason) => {
                let mut card = Card::default();
                name(&mut card);
                if let Some(provider) = frame.generation.providers.get(&seat.provider) {
                    card.name.clone_from(&provider.name);
                }
                if key.as_ref().is_some_and(|target| !target.sure) {
                    return;
                }
                store.fail_at(
                    (&seat, key.as_ref().map(|key| key.tag.as_str())),
                    card,
                    reason,
                    context,
                );
            }
        }
    }
}

async fn collect_readings(
    reader: Option<&dyn Reader>,
    frame: &Frame,
    store: &Store,
    (seats, plans): (Vec<Target>, Vec<account_plan::Target>),
    request: (Request, Timestamp),
) -> (Vec<Sample>, Vec<account_plan::Sample>) {
    let Some(reader) = reader else {
        return Default::default();
    };
    let samples = collect(reader, frame, store, seats, request).await;
    let cloud = account_plan::collect(reader, frame, store, plans, request).await;
    (samples, cloud)
}

async fn collect(
    reader: &dyn Reader,
    frame: &Frame,
    store: &Store,
    targets: Vec<Target>,
    (mode, now): (Request, Timestamp),
) -> Vec<Sample> {
    let budget = Duration::from_secs(if matches!(mode, Request::Refresh) {
        27
    } else {
        10
    });
    let end = Instant::now() + budget;
    stream::iter(targets.into_iter().map(|target| async move {
        let claim = if let Some(key) = &target.key {
            let ttl = if matches!(mode, Request::Refresh) {
                Duration::ZERO
            } else {
                Duration::from_secs(60)
            };
            Some(store.key_claim((frame.generation.serial, &target.seat, &key.tag), now, ttl)?)
        } else if frame.generation.settings.quota_reads_asked {
            let serial = frame.generation.serial;
            Some(if matches!(mode, Request::Cached) {
                store.cached_subscription(serial, &target.seat)?
            } else {
                store.claim_subscription(serial, &target.seat, now)?
            })
        } else {
            None
        };
        let attempt = store.begin_read(frame.generation.serial);
        let timeout = if matches!(mode, Request::Cached) {
            Ok(None)
        } else {
            Err(Failure::Temporary)
        };
        let result = timeout_at(end, async {
            if let Some(key) = &target.key {
                reader
                    .sample_key(frame, &target.seat, key.kind, key.account_plan)
                    .await
                    .map(|v| v.map(Reading::Fresh))
            } else {
                reader.sample(frame, &target.seat, &target.user, mode).await
            }
        })
        .await
        .unwrap_or(timeout)
        .transpose();
        if let Some(result) = result {
            Some(Sample(target, attempt, result, claim))
        } else {
            if let Some(claim) = claim {
                claim.complete(now, true, || {});
            }
            None
        }
    }))
    .buffer_unordered(4)
    .filter_map(std::future::ready)
    .collect()
    .await
}

fn targets(
    source: &Cached<'_>,
    scope: &quotas::Scope<'_>,
    selection: &[(String, String)],
) -> Vec<Target> {
    let mut seen = HashSet::new();
    let selected = |id: &str, user: &str| {
        selection.iter().any(|(provider, name)| {
            provider.is_empty()
                || provider == id && (name.trim().is_empty() || user_key(name) == user_key(user))
        })
    };
    let mut out = Vec::new();
    for p in &source.frame.generation.providers.providers {
        if !live(source, p) || p.is_remote() {
            continue;
        }
        let Some(rows) = source.accounts.accounts.get(&p.id) else {
            continue;
        };
        for row in rows {
            if row.current(source.now.as_millisecond())
                && selected(&p.id, &row.user)
                && scope.card(&p.id, &row.user)
            {
                let seat = AccountKey {
                    provider: p.id.clone(),
                    id: row.id.clone(),
                };
                if seen.insert(seat.clone()) {
                    let user = user_key(&row.user);
                    let allow_legacy = !rows
                        .iter()
                        .any(|other| other.id != row.id && user_key(&other.user) == user);
                    out.push(Target {
                        seat,
                        user: row.user.clone(),
                        allow_legacy,
                        key: None,
                    });
                }
            }
        }
    }
    out
}

fn live(source: &Cached<'_>, p: &moepie_core::providers::ProviderSettings) -> bool {
    p.enabled
        && !source.accounts.unavailable_accounts.contains(&p.id)
        && source
            .frame
            .generation
            .settings
            .provider_off_until
            .get(&p.id)
            .is_none_or(|at| *at <= source.now)
}

fn key_targets(
    source: &Cached<'_>,
    scope: &quotas::Scope<'_>,
    (provider, user): &(String, String),
    mode: Request,
    gap: &quotas::Cooldown,
) -> Vec<Target> {
    let now = source.now;
    let mut out = Vec::new();
    let directed =
        matches!(mode, Request::Refresh) && !provider.is_empty() && !user.trim().is_empty();
    let located = directed.then(|| {
        source
            .store
            .located(now, Some(source.frame.generation.serial))
    });
    for p in &source.frame.generation.providers.providers {
        if !live(source, p)
            || p.is_remote()
            || p.account_only
            || source.accounts.accounts.contains_key(&p.id)
            || matches!(mode, Request::Refresh) && !provider.is_empty() && provider != &p.id
        {
            continue;
        }
        let shared = located
            .as_ref()
            .map(|rows| Groups::of(source, p, rows, Some(scope)).selection(p, now, user))
            .unwrap_or_default();
        for k in p.enabled_keys(now) {
            let owner = key::key_owner(p, k, now);
            let direct = !matches!(mode, Request::Refresh) || owner.selects(user);
            if !scope.key(&p.id, &owner.owners) || !direct && !shared.contains(&k.id) {
                continue;
            }
            let seat = AccountKey {
                provider: p.id.clone(),
                id: k.id.clone(),
            };
            let keys: Vec<_> = key::Kind::ALL
                .into_iter()
                .filter(|kind| direct || *kind == key::Kind::Balance)
                .filter_map(|kind| {
                    let tag = key::key_tag(kind, k);
                    let sure = match key::Source::of(p, k, kind) {
                        Ok(Some(src)) => {
                            if src.uses_separate_credential()
                                && !scope.key(&p.id, &key::account::owners(p, now))
                            {
                                return None;
                            }
                            src.sure
                        }
                        Ok(None) => return None,
                        Err(_) => true,
                    };
                    let old = source.store.key_card(&seat, &tag, now);
                    let recent = old
                        .as_ref()
                        .and_then(|card| card.read_at)
                        .is_some_and(|at| now.as_second() - at.as_second() < 60);
                    if matches!(mode, Request::Live) && recent {
                        return None;
                    }
                    Some(KeyTarget {
                        kind,
                        tag,
                        sure: sure || old.is_some(),
                        account_plan: p.enabled_keys(now).nth(1).is_none(),
                    })
                })
                .collect();
            if keys.is_empty()
                || matches!(mode, Request::Refresh)
                    && !gap.claim(&p.id, &format!("key/{}", k.id), Instant::now())
            {
                continue;
            }
            out.extend(keys.into_iter().map(|key| Target {
                seat: seat.clone(),
                user: owner.legacy_user.clone(),
                allow_legacy: true,
                key: Some(key),
            }));
        }
    }
    out
}
