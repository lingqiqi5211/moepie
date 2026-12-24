use moepie_core::usage::{Dimension, Filter, Ledger, Page, Record, SqliteLedger};
use moepie_unit_tests::TestSandbox;

#[test]
fn model_summary_splits_router_picks_and_historical_places_only() {
    let home = TestSandbox::new();
    let db = SqliteLedger::open(home.home()).unwrap();
    for (model, served, host, input) in [
        ("auto", "vendor/m", "client", 10),
        ("auto", "vendor/m", "plugin as client", 5),
        ("auto", "vendor/m", "new", 2),
        ("auto", "other", "client", 7),
        ("auto", "", "client", 5),
        ("auto", "openrouter/auto", "client", 9),
        ("default", "vendor/m", "client", 11),
        ("openrouter/auto", "vendor/m", "client", 12),
        ("group/fast", "vendor/m", "client", 13),
        ("auto/fast", "vendor/m", "client", 14),
        ("free", "vendor/m", "client", 15),
        ("vendor/m", "vendor/m", "client", 16),
        ("vendor/m", "different", "client", 17),
        ("vendor/m", "m-2026-01-01", "client", 18),
        ("group/fast", "FAST-001", "client", 19),
        ("autopilot-1", "vendor/m", "client", 20),
        ("auto", "us.anthropic.auto-preview@256k[1m]", "client", 1),
    ] {
        let record = Record {
            time: "2026-09-01T00:00:00Z".into(),
            provider: "p".into(),
            model: model.into(),
            served: served.into(),
            host: host.into(),
            input,
            ..Record::default()
        };
        db.try_append(record.recorded().unwrap()).unwrap();
    }
    db.flush().unwrap();
    let f = Filter::default();
    let mut page = Page {
        limit: 2,
        cursor: None,
    };
    let mut groups = Vec::new();
    for _ in 0..8 {
        let report = db.groups(&f, Dimension::ModelSummary, &page).unwrap();
        assert_eq!(report.totals.requests, 17);
        groups.extend(report.groups);
        page.cursor = report.next_cursor;
        if page.cursor.is_none() {
            break;
        }
    }
    assert!(page.cursor.is_none());
    let mut got = Vec::new();
    for group in &groups {
        assert_eq!(group.provider.as_deref(), Some("p"));
        got.push((
            group.router.as_deref().unwrap_or_default(),
            group.value.as_deref().unwrap(),
            group.place.as_deref().unwrap(),
            group.totals.input,
        ));
    }
    got.sort();
    assert_eq!(
        got,
        [
            ("", "auto", "client", 15),
            ("", "autopilot-1", "client", 20),
            ("", "group/fast", "client", 19),
            ("", "vendor/m", "client", 51),
            ("auto", "other", "client", 7),
            ("auto", "vendor/m", "client", 15),
            ("auto", "vendor/m", "new", 2),
            ("auto/fast", "vendor/m", "client", 14),
            ("default", "vendor/m", "client", 11),
            ("free", "vendor/m", "client", 15),
            ("group/fast", "vendor/m", "client", 13),
            ("openrouter/auto", "vendor/m", "client", 12),
        ]
    );
    let exact = Filter {
        model: Some("auto".into()),
        ..f
    };
    let raw = db
        .groups(&exact, Dimension::Model, &Page::default())
        .unwrap();
    assert_eq!(raw.groups.len(), 1);
    assert_eq!(raw.groups[0].totals.input, 39);
}
