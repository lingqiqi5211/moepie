use super::{Input, catalog, quotas, unavailable};
use crate::{
    live::Frame,
    own::{
        Call,
        quotas::{Read, Reader, Reading, Request, Source, cached::Cached},
    },
};
use axum::{http::Method, response::Response};
use futures_util::{StreamExt, stream};
use moepie_core::{
    accounts::AccountKey,
    clock::Timestamp,
    quotas::{Card, Failure, ReadAttempt, SeatRead, Store, user_key},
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
            pending: Default::default(),
        };
        let refresh = request.method() == Method::POST;
        let path = request.uri().path();
        let mode = if refresh {
            Request::Refresh
        } else if path == "/v1/magpie/quotas" && call.query("kept") != "1" {
            Request::Live
        } else {
            Request::Cached
        };
        let (initial, targets) = catalog::with_readings(&frame, self.now, &readings, |inv| {
            let Ok(scope) = quotas::scope(call, inv) else {
                return (Some(unavailable()), vec![]);
            };
            if refresh {
                let response =
                    quotas::refresh(call, inv, &source, Instant::now(), &self.host.cooldown);
                let selection = source.pending.take();
                (Some(response), targets(&source, &scope, &selection))
            } else {
                let picks = if matches!(path, "/v1/magpie/quotas" | "/v1/magpie/quotas/cards") {
                    targets(&source, &scope, &[(String::new(), String::new())])
                } else {
                    Vec::new()
                };
                (None, picks)
            }
        });
        let reader = services
            .quota_reader
            .as_deref()
            .filter(|_| !targets.is_empty());
        let Some(reader) = reader else {
            return initial.unwrap_or_else(|| {
                catalog::with_readings(&frame, self.now, &readings, |inv| {
                    quotas::get(call, inv, &source, self.now)
                })
            });
        };
        let samples = collect(reader, &frame, &services.quotas, targets, mode).await;
        let gateway = self.host.gateway.clone();
        let Ok(active) = tokio::task::spawn_blocking(move || gateway.pin()).await else {
            return unavailable();
        };
        let now = services.clock.now();
        let current = Arc::ptr_eq(&frame.generation, &active.generation);
        let (frame, readings) = if current {
            for sample in samples {
                sample.commit(&services.quotas, &frame, now);
            }
            (frame, readings)
        } else {
            let readings = active
                .account_readings(services.accounts.as_deref(), now)
                .await
                .unwrap_or_default();
            (active, readings)
        };
        let source = Cached {
            frame: &frame,
            accounts: &readings,
            store: &services.quotas,
            now,
            pending: Default::default(),
        };
        catalog::with_readings(&frame, now, &readings, |inv| {
            if refresh {
                match quotas::scope(call, inv) {
                    Ok(scope) => scope.reply(source.read(Read::Cards), true),
                    Err(reply) => *reply,
                }
            } else {
                quotas::get(call, inv, &source, now)
            }
        })
    }
}

struct Target {
    seat: AccountKey,
    user: String,
    allow_legacy: bool,
}

struct Sample(Target, ReadAttempt, Result<Reading, Failure>);
impl Sample {
    fn commit(self, store: &Store, frame: &Frame, now: Timestamp) {
        let Self(target, attempt, outcome) = self;
        let Target {
            seat,
            user,
            allow_legacy,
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
                store.observe_seat(&seat, card, fresh, context);
            }
            Err(reason) => {
                let mut card = Card::default();
                name(&mut card);
                if let Some(provider) = frame.generation.providers.get(&seat.provider) {
                    card.name.clone_from(&provider.name);
                }
                store.fail(&seat, card, reason, context);
            }
        }
    }
}

async fn collect(
    reader: &dyn Reader,
    frame: &Frame,
    store: &Store,
    targets: Vec<Target>,
    mode: Request,
) -> Vec<Sample> {
    let budget = Duration::from_secs(if matches!(mode, Request::Refresh) {
        27
    } else {
        10
    });
    let end = Instant::now() + budget;
    stream::iter(targets.into_iter().map(|target| async move {
        let attempt = store.begin_read(frame.generation.serial);
        let timeout = if matches!(mode, Request::Cached) {
            Ok(None)
        } else {
            Err(Failure::Temporary)
        };
        let result = timeout_at(end, reader.sample(frame, &target.seat, &target.user, mode))
            .await
            .unwrap_or(timeout)
            .transpose()?;
        Some(Sample(target, attempt, result))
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
        if !p.enabled
            || p.is_remote()
            || source.accounts.unavailable_accounts.contains(&p.id)
            || source
                .frame
                .generation
                .settings
                .provider_off_until
                .get(&p.id)
                .is_some_and(|at| *at > source.now)
        {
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
                    });
                }
            }
        }
    }
    out
}
