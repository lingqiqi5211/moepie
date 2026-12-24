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
