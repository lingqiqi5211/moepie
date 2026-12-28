use super::*;
use moepie_core::accounts::Discovery;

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

#[test]
fn refresh_is_scoped_to_snapshot_seat_and_credential() {
    let cache = Arc::new(Cache::default());
    let start = Instant::now() - Duration::from_secs(1);
    let home = snapshot();
    let one = checkout(&home, start, "one", b"synthetic-before");
    assert!(cache.claim(&one.key, &one.snapshot).is_some());
    confirm(&cache, &one);
    assert!(cache.claim(&one.key, &one.snapshot).is_none());

    let second = checkout(&home, start, "two", b"synthetic-before");
    assert!(cache.claim(&second.key, &second.snapshot).is_some());
    let replacement = checkout(
        &home,
        start + Duration::from_millis(1),
        "one",
        b"synthetic-next",
    );
    confirm(&cache, &replacement);
    assert!(cache.claim(&one.key, &one.snapshot).is_some());
    assert!(cache.claim(&one.key, &one.snapshot).is_none());

    let new_home = snapshot();
    let moved = checkout(
        &new_home,
        start + Duration::from_millis(2),
        "one",
        b"synthetic-next",
    );
    assert!(cache.claim(&moved.key, &moved.snapshot).is_some());
    confirm(&cache, &moved);
    assert!(cache.claim(&moved.key, &moved.snapshot).is_none());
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
    cache.attempted(&current, Instant::now());
    cache.note(&current, Instant::now(), vec![limit(17.)], Sample::Reply);
    assert!(cache.claim(&old.key, &old.snapshot).is_some());
    assert!(cache.claim(&current.key, &current.snapshot).is_none());
    confirm(&cache, &old);
    cache.note(&old, Instant::now(), vec![limit(99.)], Sample::Reply);
    let state = cache.lock();
    let row = &state.entries[&current.key];
    assert!(row.snapshot.ptr_eq(&current.snapshot));
    assert_eq!(row.windows.values().next().unwrap().1.used, 17.);
}
