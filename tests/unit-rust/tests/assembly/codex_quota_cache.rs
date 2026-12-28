use super::*;
use moepie_core::accounts::Discovery;

impl crate::Running {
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
    cache.claim(&who.key, &who.snapshot, &who.observed)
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
    drop(first);
    assert_eq!(cache.lock().flights.len(), 1);
    second.attempted(&new, Instant::now()).unwrap();
    drop(second);
    assert!(cache.lock().flights.is_empty());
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
            access_only: false,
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
        SystemClock.now(),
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
