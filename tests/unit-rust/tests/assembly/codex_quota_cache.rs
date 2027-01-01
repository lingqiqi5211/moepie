use super::*;
use moepie_core::accounts::Discovery;
use moepie_gateway::live::Frame;

impl crate::Running {
    pub(crate) fn usage_sample(&self, seat: &str) -> Box<dyn Fn() -> Option<f64> + Send + Sync> {
        let cache = Arc::downgrade(&self.codex.as_ref().unwrap().quotas);
        let key = AccountKey {
            provider: ID.into(),
            id: seat.into(),
        };
        Box::new(move || {
            let cache = cache.upgrade()?;
            let state = cache.lock();
            let row = state.entries.get(&key)?;
            let (_, limit) = row
                .windows
                .values()
                .find(|(_, limit)| limit.span == Duration::from_secs(18_000))?;
            Some(limit.used)
        })
    }

    pub(crate) fn usage_drain_observer(&self) -> Box<dyn Fn() -> bool + Send + Sync> {
        let cache = Arc::downgrade(&self.codex.as_ref().unwrap().quotas);
        Box::new(move || cache.upgrade().is_some_and(|c| c.lock().closed))
    }
}

fn snapshot() -> Arc<Snapshot> {
    Arc::new(Snapshot {
        discovery: Discovery::Enabled,
        accounts: Default::default(),
        unavailable: Arc::default(),
        next_change: None,
        codex_credentials: Arc::default(),
        claude_owners: Arc::default(),
    })
}

fn checkout(snapshot: &Arc<Snapshot>, checked_at: Instant, seat: &str, token: &[u8]) -> Checkout {
    Checkout {
        key: AccountKey {
            provider: ID.into(),
            id: seat.into(),
        },
        observed: Observed::new(seat.into(), token).unwrap(),
        access_only: false,
        proxy: None,
        snapshot: Arc::downgrade(snapshot),
        checked_at,
        ultra: Default::default(),
        loopback: None,
    }
}

fn confirm(cache: &Cache, checkout: &Checkout) {
    let frame = Frame::explicit(Default::default());
    let policy = Arc::new(RoutePolicy::new(
        &frame.generation,
        &moepie_core::accounts::codex::provider(),
    ));
    cache.confirm(checkout, (policy, checkout.key.id.clone()));
}

fn limit(used: f64) -> Limit {
    Limit {
        span: Duration::from_secs(18_000),
        used,
        ..Default::default()
    }
}

fn claim(cache: &Arc<Cache>, who: &Checkout) -> Option<Flight> {
    cache.claim(
        &who.key,
        &who.snapshot,
        &moepie_core::accounts::codex::Observation {
            observed: who.observed.clone(),
            access_only: who.access_only,
        },
        moepie_gateway::own::quotas::Request::Live,
    )
}

#[tokio::test]
async fn closing_usage_waits_for_all_workers_and_refuses_new_claims() {
    let cache = Arc::new(Cache::default());
    let home = snapshot();
    let seat = |id| checkout(&home, Instant::now(), id, b"synthetic-before");
    let first = claim(&cache, &seat("one")).unwrap();
    let second = claim(&cache, &seat("two")).unwrap();
    let mut caller = first.done.subscribe();
    let mut drain = std::pin::pin!(cache.drain());
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    assert!(drain.as_mut().poll(&mut cx).is_pending());
    assert!(claim(&cache, &seat("three")).is_none());
    drop(first);
    assert!(caller.changed().await.is_err());
    assert!(drain.as_mut().poll(&mut cx).is_pending());
    drop(second);
    assert!(drain.as_mut().poll(&mut cx).is_ready());
    assert!(cache.lock().flights.is_empty());
    assert!(claim(&cache, &seat("four")).is_none());
}

#[test]
fn in_flight_usage_follows_credentials_across_publications() {
    let cache = Arc::new(Cache::default());
    let home = snapshot();
    let next = snapshot();
    let old = checkout(&home, Instant::now(), "one", b"synthetic-before");
    let same = checkout(&next, Instant::now(), "one", b"synthetic-before");
    let new = checkout(&next, Instant::now(), "one", b"synthetic-after");
    let first = claim(&cache, &old).unwrap();
    assert!(claim(&cache, &same).is_none());
    let second = claim(&cache, &new).unwrap();
    assert_eq!(first.attempted(&new, Instant::now()), Err(Error::Busy));
    assert_eq!(cache.lock().flights.len(), 1);
    drop(first);
    second.attempted(&new, Instant::now()).unwrap();
    drop(second);
    assert!(cache.lock().flights.is_empty());
}

#[test]
fn overlapping_renewals_leave_one_owner_for_the_same_recheck() {
    for proactive in [false, true] {
        for reversed in [false, true] {
            let cache = Arc::new(Cache::default());
            let (a, b, c) = (snapshot(), snapshot(), snapshot());
            let old = checkout(&a, Instant::now(), "one", b"original");
            let replacement = checkout(&b, Instant::now(), "one", b"edited");
            let fresh = checkout(&c, Instant::now(), "one", b"rotated");
            let first = claim(&cache, &old).unwrap();
            let second = claim(&cache, &replacement).unwrap();
            if proactive {
                // Both checkouts found the edited credential about to expire.
                first.recovering(&replacement);
            } else {
                first.attempted(&old, Instant::now()).unwrap();
                second.attempted(&replacement, Instant::now()).unwrap();
                first.recovering(&old);
            }
            second.recovering(&replacement);
            assert!(claim(&cache, &fresh).is_none());
            let (early, late) = if reversed {
                (second, first)
            } else {
                (first, second)
            };
            // Keep both handles alive until both decisions have been made.
            let results = [
                early.attempted(&fresh, Instant::now()),
                late.attempted(&fresh, Instant::now()),
            ];
            assert_eq!(results, [Ok(()), Err(Error::Busy)]);
            drop(late);
            assert_eq!(projected(&cache, &fresh), (true, false));
            assert!(claim(&cache, &fresh).is_none());
            drop(early);
            assert_eq!(projected(&cache, &fresh), (false, true));
        }
    }
}

#[test]
fn a_delayed_renewal_does_not_repeat_an_already_finished_recheck() {
    let cache = Arc::new(Cache::default());
    let (a, b, c) = (snapshot(), snapshot(), snapshot());
    let old = checkout(&a, Instant::now(), "one", b"original");
    let edited = checkout(&b, Instant::now(), "one", b"edited");
    let fresh = checkout(&c, Instant::now(), "one", b"rotated");
    let first = claim(&cache, &old).unwrap();
    let second = claim(&cache, &edited).unwrap();
    first.recovering(&old);
    second.recovering(&edited);
    second.attempted(&fresh, Instant::now()).unwrap();
    drop(second);
    assert_eq!(first.attempted(&fresh, Instant::now()), Err(Error::Busy));
}

#[test]
fn overlapping_rotations_only_deduplicate_credentials_that_were_read() {
    for last in [b"first".as_slice(), b"second", b"unseen"] {
        let cache = Arc::new(Cache::default());
        let (a, b, c) = (snapshot(), snapshot(), snapshot());
        let one = checkout(&a, Instant::now(), "one", b"original");
        let two = checkout(&b, Instant::now(), "one", b"edited");
        let three = checkout(&c, Instant::now(), "one", b"edited again");
        let first = claim(&cache, &one).unwrap();
        let second = claim(&cache, &two).unwrap();
        let delayed = claim(&cache, &three).unwrap();
        first.recovering(&one);
        second.recovering(&two);
        delayed.recovering(&three);
        for (reader, token) in [(first, b"first".as_slice()), (second, b"second")] {
            let next = checkout(&a, Instant::now(), "one", token);
            reader.attempted(&next, Instant::now()).unwrap();
        }
        let next = checkout(&a, Instant::now(), "one", last);
        let expected = if last == b"unseen" {
            Ok(())
        } else {
            Err(Error::Busy)
        };
        assert_eq!(delayed.attempted(&next, Instant::now()), expected);
    }
}

#[test]
fn an_old_renewal_cannot_cancel_a_replacement_access_only_read() {
    for already_claimed in [true, false] {
        let cache = Arc::new(Cache::default());
        let (a, b) = (snapshot(), snapshot());
        let old = checkout(&a, Instant::now(), "one", b"original");
        let mut manual = checkout(&b, Instant::now(), "one", b"edited");
        manual.access_only = true;
        let first = claim(&cache, &old).unwrap();
        first.attempted(&old, Instant::now()).unwrap();
        let second = already_claimed.then(|| claim(&cache, &manual).unwrap());
        first.recovering(&old);
        let second = second.unwrap_or_else(|| claim(&cache, &manual).unwrap());
        assert_eq!(second.attempted(&manual, Instant::now()), Ok(()));
        assert_eq!(projected(&cache, &manual), (false, true));
        second.recovering(&manual);
        assert_eq!(projected(&cache, &manual), (true, false));
    }
}

fn projected(cache: &Cache, who: &Checkout) -> (bool, bool) {
    use moepie_core::{
        accounts::codex,
        clock::{Clock, SystemClock},
    };
    let mut home = snapshot();
    Arc::get_mut(&mut home).unwrap().codex_credentials = Arc::new(HashMap::from([(
        who.key.clone(),
        codex::Observation {
            observed: who.observed.clone(),
            access_only: who.access_only,
        },
    )]));
    let mut readings = Readings::default();
    readings.accounts.insert(
        ID.into(),
        vec![moepie_gateway::plan::Account {
            id: who.key.id.clone(),
            test_off: true,
            ..Default::default()
        }],
    );
    let frame = Frame::explicit(Default::default());
    cache.project(
        &mut readings,
        &home,
        &RoutePolicy::new(&frame.generation, &codex::provider()),
        (SystemClock.now(), &Settings::default()),
    );
    let seat = &readings.accounts[ID][0];
    (seat.disabled, seat.test_off)
}

#[test]
fn a_published_rotation_cannot_be_routed_or_claimed_before_its_recheck() {
    let cache = Arc::new(Cache::default());
    let home = snapshot();
    let next = snapshot();
    let old = checkout(&home, Instant::now(), "one", b"rejected");
    let fresh = checkout(&next, Instant::now(), "one", b"rotated");
    let flight = claim(&cache, &old).unwrap();
    confirm(&cache, &old);
    flight.attempted(&old, Instant::now()).unwrap();
    flight.recovering(&old);
    // The writer can publish the rotated account before renewal returns.
    assert_eq!(projected(&cache, &fresh), (true, false));
    confirm(&cache, &fresh);
    assert!(claim(&cache, &fresh).is_none());
    assert_eq!(projected(&cache, &old), (true, false));
    let other = snapshot();
    let mut moved = checkout(&other, Instant::now(), "different-workspace", b"rotated");
    moved.key = old.key.clone();
    assert_eq!(projected(&cache, &moved), (false, true));
    assert!(claim(&cache, &moved).is_some());
    flight.attempted(&fresh, Instant::now()).unwrap();
    assert_eq!(projected(&cache, &fresh), (true, false));
    let edited = snapshot();
    let manual = checkout(&edited, Instant::now(), "one", b"user-replacement");
    assert_eq!(projected(&cache, &manual), (false, true));
    assert!(claim(&cache, &manual).is_some());
    drop(flight);
    assert_eq!(projected(&cache, &fresh), (false, true));
}

#[test]
fn refresh_is_scoped_to_snapshot_seat_and_credential() {
    let cache = Arc::new(Cache::default());
    let start = Instant::now() - Duration::from_secs(1);
    let home = snapshot();
    let one = checkout(&home, start, "one", b"synthetic-before");
    assert!(claim(&cache, &one).is_some());
    confirm(&cache, &one);
    assert!(claim(&cache, &one).is_none());

    let second = checkout(&home, start, "two", b"synthetic-before");
    assert!(claim(&cache, &second).is_some());
    let replacement = checkout(
        &home,
        start + Duration::from_millis(1),
        "one",
        b"synthetic-next",
    );
    confirm(&cache, &replacement);
    assert!(claim(&cache, &replacement).is_some());
    assert!(claim(&cache, &replacement).is_none());

    let new_home = snapshot();
    let moved = checkout(
        &new_home,
        start + Duration::from_millis(2),
        "one",
        b"synthetic-next",
    );
    assert!(claim(&cache, &moved).is_some());
    confirm(&cache, &moved);
    assert!(claim(&cache, &moved).is_none());
}

#[test]
fn later_checkout_and_send_time_win_over_late_samples() {
    let cache = Cache::default();
    let start = Instant::now() - Duration::from_secs(1);
    let at = |ms| start + Duration::from_millis(ms);
    let home = snapshot();
    let old = checkout(&home, at(1), "one", b"synthetic-original");
    let next = checkout(&home, at(2), "one", b"synthetic-next");
    let restored = checkout(&home, at(3), "one", b"synthetic-original");
    let concurrent = checkout(&home, at(4), "one", b"synthetic-original");
    confirm(&cache, &old);
    confirm(&cache, &next);
    confirm(&cache, &restored);
    confirm(&cache, &concurrent);
    confirm(&cache, &old);
    cache.note(
        &restored,
        at(7),
        vec![limit(31.)],
        Sample::Usage(Some("current".into())),
    );
    cache.note(
        &concurrent,
        at(6),
        vec![limit(79.)],
        Sample::Usage(Some("late".into())),
    );
    cache.note(&next, at(8), vec![limit(91.)], Sample::Reply);
    cache.note(&old, at(9), vec![limit(99.)], Sample::Reply);
    let state = cache.lock();
    let row = &state.entries[&restored.key];
    assert_eq!(row.windows.values().next().unwrap().1.used, 31.);
    assert_eq!(row.plan.as_ref().unwrap().1, "current");
}

#[test]
fn limit_only_reply_preserves_credits_until_the_next_full_reading() {
    let cache = Cache::default();
    let start = Instant::now() - Duration::from_secs(1);
    let home = snapshot();
    let seat = checkout(&home, start, "one", b"synthetic-only");
    confirm(&cache, &seat);
    let at = |ms| start + Duration::from_millis(ms);
    let paid = Limit {
        credits: true,
        ..limit(90.)
    };
    cache.note(&seat, at(1), vec![paid.clone()], Sample::Usage(None));
    cache.note(&seat, at(2), vec![limit(100.)], Sample::Reply);
    {
        let state = cache.lock();
        let window = &state.entries[&seat.key].windows.values().next().unwrap().1;
        assert_eq!(window.used, 100.);
        assert!(window.credits);
    }
    cache.note(&seat, at(3), vec![limit(100.)], Sample::Usage(None));
    cache.note(&seat, at(2), vec![paid], Sample::Usage(None));
    let state = cache.lock();
    assert!(
        !state.entries[&seat.key]
            .windows
            .values()
            .next()
            .unwrap()
            .1
            .credits
    );
}

#[test]
fn replaced_snapshot_cannot_be_reinstated_by_an_old_checkout() {
    let cache = Arc::new(Cache::default());
    let start = Instant::now() - Duration::from_secs(1);
    let old_home = snapshot();
    let new_home = snapshot();
    let old = checkout(&old_home, start, "one", b"synthetic-same");
    let current = checkout(
        &new_home,
        start + Duration::from_millis(1),
        "one",
        b"synthetic-same",
    );
    confirm(&cache, &old);
    confirm(&cache, &current);
    let flight = claim(&cache, &current).unwrap();
    flight.attempted(&current, Instant::now()).unwrap();
    drop(flight);
    cache.note(&current, Instant::now(), vec![limit(17.)], Sample::Reply);
    assert!(claim(&cache, &old).is_some());
    assert!(claim(&cache, &current).is_none());
    confirm(&cache, &old);
    cache.note(&old, Instant::now(), vec![limit(99.)], Sample::Reply);
    let state = cache.lock();
    let row = &state.entries[&current.key];
    assert!(row.snapshot.ptr_eq(&current.snapshot));
    assert_eq!(row.windows.values().next().unwrap().1.used, 17.);
}
