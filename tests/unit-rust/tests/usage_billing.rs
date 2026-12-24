use jiff::{Timestamp, tz::TimeZone};
use moepie_core::{
    pricing::{Price, PriceLookup, Rates},
    usage::{Dimension, Filter, Ledger, Page, Record, SqliteLedger, Unit, UsageNames, UsageView},
};
use moepie_unit_tests::TestSandbox;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

struct Catalog(f64, AtomicUsize);
impl PriceLookup for Catalog {
    fn price(&self, provider: &str, model: &str, at: Timestamp) -> Option<Price> {
        self.1.fetch_add(1, Ordering::Relaxed);
        assert_eq!(provider, "old");
        let input = match model {
            "a" => self.0 * if at.as_second() % 2 == 0 { 1. } else { 3. },
            "b" => 100.,
            _ => return None,
        };
        Some(Price {
            base: Rates {
                input,
                cache_read: input / 10.,
                ..Rates::default()
            },
            ..Price::default()
        })
    }
}
struct Names;
impl UsageNames for Names {
    fn alias<'a>(&'a self, id: &'a str) -> &'a str {
        if matches!(id, "a" | "missing") {
            "b"
        } else {
            id
        }
    }
    fn provider<'a>(&'a self, id: &'a str, _: Timestamp) -> &'a str {
        if id == "old" { "new" } else { id }
    }
}
fn view(db: &SqliteLedger, input: f64) -> Arc<Catalog> {
    let prices = Arc::new(Catalog(input, AtomicUsize::new(0)));
    db.set_view(UsageView {
        prices: prices.clone(),
        names: Arc::new(Names),
    })
    .unwrap();
    prices
}
fn row(sec: i64, model: &str) -> Record {
    Record {
        provider: "old".into(),
        model: model.into(),
        input: 1_000_000,
        status: 200,
        ..Record::start(
            Timestamp::from_second(1_800_000_000 + sec).unwrap(),
            &TimeZone::UTC,
        )
    }
}
fn append(db: &SqliteLedger, record: Record) {
    db.try_append(record.recorded().unwrap()).unwrap();
}

#[test]
fn a_large_charge_preserves_the_sum_of_many_sub_cent_charges() {
    let home = TestSandbox::new();
    let db = SqliteLedger::open(home.home()).unwrap();
    // The small amounts are exact binary fractions, each below half an ULP.
    let large = 2_f64.powi(40);
    let small = 2_f64.powi(-15);
    for i in 0..=64 {
        append(
            &db,
            Record {
                cost: Some(if i == 0 { large } else { small }),
                ..row(i, "a")
            },
        );
    }
    db.flush().unwrap();
    let totals = db.totals(&Filter::default()).unwrap();
    assert_eq!(totals.requests, 65);
    assert_eq!(totals.cost_usd, Some(large + 64. * small));
}

#[test]
fn every_read_prices_history_at_the_calls_hour_without_rewriting_records() {
    let home = TestSandbox::new();
    let db = SqliteLedger::open(&home.path("data")).unwrap();
    append(
        &db,
        Record {
            cache_read: 400_000,
            tier_served: "priority".into(),
            ..row(0, "a")
        },
    );
    append(&db, row(1, "a"));
    append(&db, row(2, "b"));
    append(&db, row(3, "missing"));
    append(
        &db,
        Record {
            cache_read: 400_000,
            cost: Some(0.),
            ..row(4, "missing")
        },
    );
    append(
        &db,
        Record {
            input: 0,
            cache_write: 20,
            ..row(5, "missing")
        },
    );
    db.flush().unwrap();
    let prices = view(&db, 3.);
    let filter = Filter::days(
        "2027-01-15".parse().unwrap(),
        "2027-01-15".parse().unwrap(),
        &TimeZone::UTC,
    )
    .unwrap();
    let page = db
        .requests(
            &filter,
            &Page {
                limit: 1,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(page.items[0].charge.cost_usd, None);
    assert_eq!(prices.1.load(Ordering::Relaxed), 0);
    let detail = db.request(1).unwrap().unwrap();
    assert_eq!(detail.charge.cost_usd, Some(3.12));
    assert_eq!(detail.record.cost, None);
    let totals = db.totals(&filter).unwrap();
    assert_eq!(totals.cost_usd, Some(112.12));
    assert_eq!(totals.unpriced, 1);
    assert_eq!(totals.cache_saved_usd, 1.08);
    for (by, name) in [(Dimension::ModelSummary, "b"), (Dimension::Provider, "new")] {
        let groups = db.groups(&filter, by, &Page::default()).unwrap().groups;
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].value.as_deref(), Some(name));
        assert_eq!(groups[0].totals, totals);
    }
    assert_eq!(
        db.series(&filter, Unit::Day, &TimeZone::UTC).unwrap()[0].totals,
        totals
    );
    view(&db, 0.);
    assert_eq!(db.totals(&filter).unwrap().cost_usd, Some(100.));
    assert_eq!(db.request(1).unwrap().unwrap().charge.cost_usd, Some(0.));
}

#[test]
fn nonfinite_quotes_are_unknown_in_detail_totals_csv_and_reservation_fallbacks() {
    let home = TestSandbox::new();
    let db = SqliteLedger::open(home.home()).unwrap();
    append(&db, row(0, "a"));
    db.flush().unwrap();
    for rate in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, f64::MAX] {
        let prices = view(&db, rate);
        let r = db.request(1).unwrap().unwrap();
        assert_eq!(r.charge.cost_usd, None);
        let f = Filter::default();
        let totals = db.totals(&f).unwrap();
        assert_eq!(
            (totals.cost_usd, totals.cache_saved_usd, totals.unpriced),
            (None, 0., 1)
        );
        let mut csv = Vec::new();
        db.write_csv(&f, &mut csv).unwrap();
        assert_eq!(
            String::from_utf8(csv)
                .unwrap()
                .lines()
                .nth(1)
                .unwrap()
                .split(',')
                .nth(14),
            Some("")
        );
        if !rate.is_finite() {
            let estimate = moepie_core::budget::Estimate {
                model: "old/a",
                ..Default::default()
            };
            assert_eq!(
                estimate.per_token(&*prices, Timestamp::UNIX_EPOCH).unwrap(),
                30e-6
            );
        }
    }
}

#[test]
fn merged_providers_share_display_filters_and_groups_but_keep_their_own_rates() {
    struct Merged;
    impl UsageNames for Merged {
        fn provider<'a>(&'a self, id: &'a str, _: Timestamp) -> &'a str {
            match id {
                "old" | "second" => "current",
                "current" => "later",
                _ => id,
            }
        }
        fn sent<'a>(&'a self, id: &str, model: &'a str, _: &str) -> &'a str {
            if matches!(id, "old" | "second") {
                "wire"
            } else {
                model
            }
        }
    }
    let home = TestSandbox::new();
    let db = SqliteLedger::open(home.home()).unwrap();
    let prices = Arc::new(Catalog(7., AtomicUsize::new(0)));
    db.set_view(UsageView {
        names: Arc::new(Merged),
        prices: prices.clone(),
    })
    .unwrap();
    for (id, cost) in [("old", None), ("second", Some(2.))] {
        append(
            &db,
            Record {
                provider: id.into(),
                provider_account: "acct".into(),
                provider_key_id: "pk".into(),
                served: "wire".into(),
                cost,
                ..row(0, "a")
            },
        );
    }
    db.flush().unwrap();
    let filter = |id: &str| Filter {
        provider: Some(id.into()),
        ..Default::default()
    };
    assert_eq!(db.totals(&filter("old")).unwrap().requests, 0);
    let f = filter("current");
    let page = Page::default();
    for by in [
        Dimension::ProviderAccount,
        Dimension::ModelAtProvider,
        Dimension::ProviderKey,
        Dimension::ModelSummary,
    ] {
        let groups = db.groups(&f, by, &page).unwrap().groups;
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].provider.as_deref(), Some("current"));
        assert_eq!(groups[0].totals.cost_usd, Some(9.));
    }
    let rows = db.requests(&f, &page).unwrap().items;
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|r| r.record.provider == "current"));
    let first = db.request(1).unwrap().unwrap();
    assert_eq!(first.record.provider, "current");
    assert_eq!(first.record.price_id(), "old");
    assert_eq!(first.record.charge(&*prices).unwrap().cost_usd, Some(7.));
    let mut csv = Vec::new();
    db.write_csv(&f, &mut csv).unwrap();
    let data = String::from_utf8(csv).unwrap();
    assert_eq!(data.matches(",current,,a,wire,false,").count(), 2);
    db.clear_usage(
        "current",
        "a",
        Timestamp::from_second(1_800_000_000).unwrap(),
    )
    .unwrap();
    assert_eq!(db.totals(&Filter::default()).unwrap().requests, 0);
}

#[test]
fn clears_are_inclusive_durable_and_only_change_the_view() {
    let home = TestSandbox::new();
    let dir = home.path("data");
    let db = SqliteLedger::open(&dir).unwrap();
    for r in [
        row(0, "a"),
        row(1, "b"),
        row(2, "c"),
        Record {
            provider: "another".into(),
            ..row(0, "a")
        },
        row(3, "a"),
    ] {
        append(&db, r);
    }
    db.flush().unwrap();
    let log = || std::fs::read(dir.join("usage.jsonl")).unwrap();
    let original = log();
    let filter = Filter::default();
    let at = |i: i64| Timestamp::from_second(1_800_000_000 + i).unwrap();
    let names = UsageView {
        names: Arc::new(Names),
        ..Default::default()
    };
    db.set_view(names.clone()).unwrap();
    assert_eq!(db.totals(&filter).unwrap().requests, 5);
    assert!(db.clear_usage("new", "", at(1)).is_err());
    let peer = SqliteLedger::open(&dir).unwrap();
    peer.clear_usage("new", "b", at(1)).unwrap();
    drop(peer);
    db.clear_usage("new", "b", at(0)).unwrap();
    assert_eq!(db.totals(&filter).unwrap().requests, 3);
    assert_eq!(
        db.requests(&filter, &Page::default())
            .unwrap()
            .items
            .iter()
            .map(|r| r.id)
            .collect::<Vec<_>>(),
        [5, 3, 4]
    );
    assert!(db.request(1).unwrap().is_none());
    let mut csv = Vec::new();
    db.write_csv(&filter, &mut csv).unwrap();
    assert_eq!(String::from_utf8(csv).unwrap().lines().count(), 4);
    assert_eq!(
        db.groups(&filter, Dimension::Provider, &Page::default())
            .unwrap()
            .totals
            .requests,
        3
    );
    let bounded = Filter {
        from: Some(at(0)),
        to: Some(at(6)),
        ..Default::default()
    };
    assert_eq!(
        db.series(&bounded, Unit::Hour, &TimeZone::UTC).unwrap()[0]
            .totals
            .requests,
        3
    );
    drop(db);
    let db = SqliteLedger::open(&dir).unwrap();
    db.set_view(names).unwrap();
    assert_eq!(db.totals(&filter).unwrap().requests, 3);
    db.clear_usage("", "", at(3)).unwrap();
    assert_eq!(db.totals(&filter).unwrap().requests, 0);
    assert_eq!(log(), original);
    let raw = rusqlite::Connection::open(db.database_path()).unwrap();
    assert_eq!(
        raw.query_row(
            "SELECT count(*) FROM calls JOIN details USING(id)",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        5
    );
    append(&db, row(4, "b"));
    db.flush().unwrap();
    assert_eq!(db.totals(&filter).unwrap().requests, 1);
}
