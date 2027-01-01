use super::*;
use moepie_core::accounts::Discovery;

fn fixture() -> (Arc<Cache>, Checkout, Arc<Snapshot>) {
    let cache = Arc::new(Cache::default());
    let home = Arc::new(Snapshot {
        discovery: Discovery::Enabled,
        accounts: Default::default(),
        unavailable: Arc::default(),
        next_change: None,
        codex_credentials: Arc::default(),
        claude_owners: Arc::default(),
    });
    let checkout = Checkout {
        key: AccountKey {
            provider: "codex".into(),
            id: "seat".into(),
        },
        observed: Observed::new("synthetic-workspace".into(), b"synthetic-stale").unwrap(),
        access_only: false,
        proxy: None,
        snapshot: Arc::downgrade(&home),
        checked_at: Instant::now(),
        ultra: Ultra::Unknown,
        loopback: None,
    };
    let mut row = Entry::new(&checkout, Instant::now());
    row.list = Some((
        Instant::now(),
        parse(br#"{"models":[{"slug":"example","base_instructions":"old","service_tiers":[{"id":"ultrafast"}]}]}"#).unwrap(),
    ));
    cache.lock().seats.insert(checkout.key.clone(), row);
    (cache, checkout, home)
}

fn reserve(cache: &Arc<Cache>, checkout: &Checkout) -> Flight {
    let (done, channel) = watch::channel(false);
    let mut state = cache.lock();
    state.seats.get_mut(&checkout.key).unwrap().pending = Some(channel.clone());
    state.flights += 1;
    Flight {
        cache: cache.clone(),
        key: checkout.key.clone(),
        channel,
        done,
    }
}

#[test]
fn valid_empty_list_clears_instructions_but_unavailable_and_malformed_do_not() {
    let (cache, checkout, _home) = fixture();
    reserve(&cache, &checkout).finish(Err(Error::Network));
    let before = cache.lock().seats[&checkout.key].selection("example");
    assert_eq!(before.prompt, "old");
    assert_eq!(before.ultra, Ultra::Supported);
    for malformed in [br#"{}"#.as_slice(), br#"{"models":null}"#, b"unavailable"] {
        assert!(parse(malformed).is_none());
    }
    reserve(&cache, &checkout).finish(Ok(parse(br#"{"models":[]}"#)));
    let state = cache.lock();
    let row = &state.seats[&checkout.key];
    assert_eq!(row.selection("example").prompt, "");
    assert_eq!(row.ultra("example"), Ultra::Unknown);
    assert!(row.list.is_some());
    assert!(row.pending.is_none());
    assert_eq!(state.flights, 0);
}

#[test]
fn finished_old_model_get_cannot_publish_into_replaced_slot() {
    let (cache, mut checkout, _home) = fixture();
    let old = reserve(&cache, &checkout);
    checkout.observed = Observed::new("synthetic-workspace".into(), b"synthetic-next").unwrap();
    cache
        .lock()
        .seats
        .insert(checkout.key.clone(), Entry::new(&checkout, Instant::now()));
    let current = reserve(&cache, &checkout);
    old.finish(Ok(parse(
        br#"{"models":[{"slug":"example","base_instructions":"wrong","service_tiers":[{"id":"ultrafast"}]}]}"#,
    )));
    {
        let state = cache.lock();
        let row = &state.seats[&checkout.key];
        assert!(row.list.is_none());
        assert!(row.pending.is_some());
        assert_eq!(state.flights, 1);
    }
    current.finish(Ok(parse(br#"{"models":[{"slug":"example","base_instructions":"base","model_messages":{"instructions_template":"template"},"service_tiers":[{"id":"priority"}]}]}"#)));
    let current = cache.lock().seats[&checkout.key].selection("example");
    assert_eq!(current.prompt, "template");
    assert_eq!(current.ultra, Ultra::Unsupported);
}

#[tokio::test(start_paused = true)]
async fn tier_evidence_requires_a_fresh_list_and_the_exact_target_slug() {
    let (cache, checkout, _home) = fixture();
    {
        let mut state = cache.lock();
        let row = state.seats.get_mut(&checkout.key).unwrap();
        let listing = br#"{"models":[{"slug":"ultra","service_tiers":[{"id":"ultrafast"}]},{"slug":"empty","service_tiers":[]},{"slug":"prompt-only","base_instructions":"still usable","service_tiers":[{}]}]}"#;
        row.list = Some((Instant::now(), parse(listing).unwrap()));
        assert_eq!(row.ultra("ultra"), Ultra::Supported);
        assert_eq!(row.ultra("empty"), Ultra::Unsupported);
        assert_eq!(row.ultra("prompt-only"), Ultra::Unsupported);
        assert_eq!(row.ultra("absent"), Ultra::Unknown);
    }
    tokio::time::advance(STALE).await;
    let state = cache.lock();
    let row = &state.seats[&checkout.key];
    assert_eq!(row.ultra("ultra"), Ultra::Unknown);
    assert_eq!(row.selection("prompt-only").prompt, "still usable");
}
