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
        loopback: None,
    };
    let mut row = Entry::new(&checkout, Instant::now());
    row.list = Some((Instant::now(), [("example".into(), "old".into())].into()));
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
    assert_eq!(cache.lock().seats[&checkout.key].prompt("example"), "old");
    for malformed in [br#"{}"#.as_slice(), br#"{"models":null}"#, b"unavailable"] {
        assert!(parse(malformed).is_none());
    }
    reserve(&cache, &checkout).finish(Ok(parse(br#"{"models":[]}"#)));
    let state = cache.lock();
    let row = &state.seats[&checkout.key];
    assert_eq!(row.prompt("example"), "");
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
        br#"{"models":[{"slug":"example","base_instructions":"wrong"}]}"#,
    )));
    {
        let state = cache.lock();
        let row = &state.seats[&checkout.key];
        assert!(row.list.is_none());
        assert!(row.pending.is_some());
        assert_eq!(state.flights, 1);
    }
    current.finish(Ok(parse(br#"{"models":[{"slug":"example","base_instructions":"base","model_messages":{"instructions_template":"template"}}]}"#)));
    assert_eq!(
        cache.lock().seats[&checkout.key].prompt("example"),
        "template"
    );
}
