use jiff::{Timestamp, tz::TimeZone};
use moepie_core::{
    pricing::{Price, PriceLookup, Rates},
    usage::{Dimension, Filter, Ledger, Page, Record, SqliteLedger, Unit, UpParts, UsageView},
};
use moepie_unit_tests::TestSandbox;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

struct Count(AtomicUsize);
impl PriceLookup for Count {
    fn price(&self, _: &str, _: &str, _: Timestamp) -> Option<Price> {
        self.0.fetch_add(1, Ordering::Relaxed);
        Some(Price {
            base: Rates {
                input: 500_000.,
                ..Default::default()
            },
            ..Default::default()
        })
    }
}
fn add(db: &SqliteLedger, name: &str, day: u8) {
    db.try_append(
        Record {
            time: format!("2026-11-{day:02}T01:00:00Z"),
            model: "m".into(),
            provider: name.into(),
            input: 3,
            output: 10,
            cache_read: 1,
            cache_write: 3,
            cache_write_1h: 1,
            reasoning: 1,
            ttft_ms: 100,
            first_text_ms: 150,
            ms: 510,
            up_bytes: 90,
            down_bytes: 10,
            up_parts: Some(UpParts {
                system: 4,
                images: 1,
                tools: 2,
            }),
            credits: Some(0.25),
            tries: 2,
            status: 200,
            ..Default::default()
        }
        .recorded()
        .unwrap(),
    )
    .unwrap();
}
#[test]
fn price_snapshot_alone_invalidates_cached_totals() {
    let home = TestSandbox::new();
    let db = SqliteLedger::open(home.home()).unwrap();
    add(&db, "p", 1);
    db.flush().unwrap();
    let mut view = UsageView::default();
    db.set_view(view.clone()).unwrap();
    let f = Filter::default();
    assert_eq!(db.totals(&f).unwrap().cost_usd, None);
    view.prices = Arc::new(Count(AtomicUsize::new(0)));
    db.set_view(view).unwrap();
    let totals = db.totals(&f).unwrap();
    assert_eq!((totals.cost_usd, totals.unpriced), (Some(1.5), 0));
}

#[test]
fn partial_first_page_never_satisfies_a_larger_group_query() {
    let home = TestSandbox::new();
    let db = SqliteLedger::open(home.home()).unwrap();
    for p in ["a", "b", "c"] {
        add(&db, p, 1);
    }
    db.flush().unwrap();
    let page = |limit| {
        db.groups(
            &Filter::default(),
            Dimension::Provider,
            &Page {
                limit,
                cursor: None,
            },
        )
        .unwrap()
    };
    let one = page(1);
    assert_eq!(one.groups.len(), 1);
    assert!(one.next_cursor.is_some());
    let all = page(4);
    assert_eq!(all.groups.len(), 3);
    assert!(all.next_cursor.is_none());
}

#[test]
fn identical_range_and_unit_use_each_viewers_midnight() {
    let home = TestSandbox::new();
    let db = SqliteLedger::open(home.home()).unwrap();
    add(&db, "p", 1);
    add(&db, "p", 2);
    db.flush().unwrap();
    let f = Filter::days(
        "2026-11-01".parse().unwrap(),
        "2026-11-02".parse().unwrap(),
        &TimeZone::UTC,
    )
    .unwrap();
    let days = |zone| db.series(&f, Unit::Day, &zone).unwrap();
    let utc = days(TimeZone::UTC);
    assert_eq!(utc.len(), 2);
    assert_eq!(
        utc[1].start,
        "2026-11-02T00:00:00Z".parse::<Timestamp>().unwrap()
    );
    let local = days(TimeZone::get("America/New_York").unwrap());
    assert_eq!(local.len(), 3);
    assert_eq!(
        local[1].start,
        "2026-11-01T04:00:00Z".parse::<Timestamp>().unwrap()
    );
    assert_eq!(
        local[2].start,
        "2026-11-02T05:00:00Z".parse::<Timestamp>().unwrap()
    );
    assert_eq!(
        local.iter().map(|p| p.totals.requests).collect::<Vec<_>>(),
        [1, 1, 0]
    );
}

#[test]
fn repeated_summary_only_visits_new_ids_even_for_backdated_peer_writes() {
    let home = TestSandbox::new();
    let db = SqliteLedger::open(home.home()).unwrap();
    let peer = SqliteLedger::open(home.home()).unwrap();
    let f = Filter::calendar("2026-11-30T22:00:00Z".parse().unwrap(), 30, &TimeZone::UTC).unwrap();
    let prices = Arc::new(Count(AtomicUsize::new(0)));
    let view = UsageView {
        prices: prices.clone(),
        ..Default::default()
    };
    db.set_view(view.clone()).unwrap();
    peer.set_view(view).unwrap();
    for day in 5..=28 {
        add(&db, "b", day);
    }
    db.flush().unwrap();
    let groups = |ledger: &SqliteLedger, limit| {
        ledger
            .groups(
                &f,
                Dimension::Provider,
                &Page {
                    limit,
                    cursor: None,
                },
            )
            .unwrap()
    };
    let daily = |ledger: &SqliteLedger| ledger.series(&f, Unit::Day, &TimeZone::UTC).unwrap();
    assert_eq!(groups(&db, 3).totals.requests, 24);
    assert_eq!(daily(&db)[0].totals.requests, 0);
    prices.0.store(0, Ordering::Relaxed);
    for name in ["a", "b", "c"] {
        add(&peer, name, 1);
    }
    peer.flush().unwrap();
    let changed = groups(&db, 3);
    assert_eq!(changed.totals, db.totals(&f).unwrap());
    assert_eq!(changed.totals.requests, 27);
    assert_eq!(changed.totals.cost_usd, Some(40.5));
    let days = daily(&db);
    assert_eq!(days[0].totals.requests, 3);
    assert!(prices.0.load(Ordering::Relaxed) <= 9);
    let cold = groups(&peer, 3);
    assert_eq!(changed.groups, cold.groups);
    assert_eq!(changed.totals, cold.totals);
    assert_eq!(days, daily(&peer));
    assert!(groups(&db, 2).next_cursor.is_some());
    add(&peer, "d", 12);
    peer.flush().unwrap();
    let more = groups(&db, 3);
    assert_eq!(more.totals.requests, 28);
    assert_eq!(more.groups.len(), 3);
    assert!(more.next_cursor.is_some());
    db.set_view(UsageView::default()).unwrap();
    assert_eq!(db.totals(&f).unwrap().unpriced, 28);
    assert_eq!(daily(&db)[0].totals.unpriced, 3);
}
