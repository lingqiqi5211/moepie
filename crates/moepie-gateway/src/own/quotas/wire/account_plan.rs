use super::{Cached, Frame, Reader, Request, Services, live, quotas};
use futures_util::{StreamExt, future::BoxFuture, stream};
use moepie_core::{
    accounts::AccountKey,
    clock::Timestamp,
    quotas::{Card, Failure, KeyClaim, ReadAttempt, SeatRead, Store, key::account, user_key},
};
use std::{collections::HashSet, time::Duration};
use tokio::time::{Instant, timeout_at};

pub(super) struct Target {
    seat: AccountKey,
    tag: String,
    user: String,
    failure: Card,
    previous: Vec<(String, Card)>,
}

pub(super) fn targets(
    source: &Cached<'_>,
    scope: &quotas::Scope<'_>,
    (provider, user): &(String, String),
    mode: Request,
    gap: &quotas::Cooldown,
) -> Vec<Target> {
    if matches!(mode, Request::Cached) {
        return Vec::new();
    }
    let refresh = matches!(mode, Request::Refresh);
    let frame = source.frame;
    let now = source.now;
    let candidates: Vec<_> = frame
        .generation
        .providers
        .providers
        .iter()
        .filter_map(|p| {
            if !live(source, p)
                || source.accounts.accounts.contains_key(&p.id)
                || refresh && !provider.is_empty() && provider != &p.id
            {
                return None;
            }
            let src = account::Source::of(p)?;
            let owners = account::owners(p, now);
            scope.key(&p.id, &owners).then_some((p, src))
        })
        .collect();
    let old = if candidates.is_empty() {
        Vec::new()
    } else {
        source.store.located(now, Some(frame.generation.serial))
    };
    let mut seen = HashSet::new();
    let mut missing = HashSet::new();
    candidates
        .iter()
        .filter_map(|(p, src)| {
            let tag = src.tag();
            if src.missing() {
                if candidates.iter().any(|(_, other)| {
                    !other.missing() && src.vendor == other.vendor && src.region == other.region
                }) || !missing.insert((src.name(), src.region.as_str()))
                {
                    return None;
                }
            } else if src.vendor != account::Vendor::Stepfun && !seen.insert(tag.clone()) {
                return None;
            }
            let seat = AccountKey {
                provider: p.id.clone(),
                id: src.cache_id(),
            };
            let user = if refresh && !provider.is_empty() {
                user_key(user)
            } else {
                String::new()
            };
            if !user.is_empty() && src.vendor != account::Vendor::Tencent {
                return None;
            }
            let previous: Vec<_> = old
                .iter()
                .filter_map(|old| {
                    let (id, old_tag) = old.tag.split_once('/')?;
                    (id == p.id
                        && src.matches_tag(old_tag)
                        && (old.account_id.is_empty() || old.account_id == seat.id)
                        && (user.is_empty() || user_key(&old.card.user) == user))
                        .then(|| (old_tag.to_owned(), old.card.clone()))
                })
                .collect();
            if !refresh
                && previous.iter().any(|(_, card)| {
                    card.read_at
                        .is_some_and(|at| now.as_second() - at.as_second() < 60)
                })
                || refresh && !gap.claim(&p.id, &tag, Instant::now())
            {
                return None;
            }
            let failure = Card {
                provider: p.id.clone(),
                name: p.name.clone(),
                kind: "plan".into(),
                plan: src.name().into(),
                ..Card::default()
            };
            Some(Target {
                seat,
                tag,
                user,
                failure,
                previous,
            })
        })
        .collect()
}

pub(super) struct Sample(
    Target,
    ReadAttempt,
    Result<Vec<(String, Card)>, Failure>,
    KeyClaim,
);
impl Sample {
    pub(super) fn commit(self, services: &Services, frame: &Frame, now: Timestamp) {
        let Self(target, attempt, response, claim) = self;
        let empty = response
            .as_ref()
            .is_ok_and(|rows| rows.iter().all(|(_, card)| card.windows.is_empty()));
        claim.complete(now, empty, || {
            Self::apply(target, attempt, response, services, (frame, now))
        });
    }

    fn apply(
        target: Target,
        attempt: ReadAttempt,
        response: Result<Vec<(String, Card)>, Failure>,
        services: &Services,
        (frame, now): (&Frame, Timestamp),
    ) {
        let store = &services.quotas;
        let context = || SeatRead {
            attempt,
            now,
            allow_legacy: true,
        };
        match response {
            Ok(readings) => {
                for (tag, mut card) in readings {
                    card.provider.clone_from(&target.seat.provider);
                    quotas::Meter::Account(&target.seat, &tag).record(
                        services,
                        frame,
                        card,
                        context(),
                    );
                }
            }
            Err(reason) if target.previous.is_empty() => store.fail_at(
                (&target.seat, Some(&target.tag)),
                target.failure,
                reason,
                context(),
            ),
            Err(reason) => {
                for (tag, card) in target.previous {
                    store.fail_at((&target.seat, Some(&tag)), card, reason, context());
                }
            }
        }
    }
}

pub(super) async fn collect(
    reader: &dyn Reader,
    frame: &Frame,
    store: &Store,
    targets: Vec<Target>,
    (mode, now): (Request, Timestamp),
) -> Vec<Sample> {
    let end = Instant::now()
        + Duration::from_secs(if matches!(mode, Request::Refresh) {
            27
        } else {
            10
        });
    let ttl = if matches!(mode, Request::Refresh) {
        Duration::ZERO
    } else {
        Duration::from_secs(60)
    };
    let mut futures: Vec<BoxFuture<'_, Option<Sample>>> = Vec::new();
    let serial = frame.generation.serial;
    for target in targets {
        futures.push(Box::pin(async move {
            let claim = store.key_claim((serial, &target.seat, &target.tag), now, ttl)?;
            let attempt = store.begin_read(serial);
            let result = timeout_at(
                end,
                reader.sample_account_plan(frame, &target.seat, &target.user),
            )
            .await
            .unwrap_or(Err(Failure::Temporary));
            Some(Sample(target, attempt, result, claim))
        }));
    }
    stream::iter(futures)
        .buffer_unordered(4)
        .filter_map(std::future::ready)
        .collect()
        .await
}
