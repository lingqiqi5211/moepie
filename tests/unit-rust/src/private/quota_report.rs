use super::*;
use crate::pricing::Rates;

struct Rows(Vec<(i64, Record)>);
impl Ledger for Rows {
    fn scan(
        &self,
        from: Timestamp,
        through: Timestamp,
        visit: &mut dyn FnMut(Timestamp, Record),
    ) -> Result<Option<Timestamp>, usage::Error> {
        for (s, row) in &self.0 {
            if (from..=through).contains(&at(*s)) {
                visit(at(*s), row.clone());
            }
        }
        Ok(Some(at(-1)))
    }
}

struct Tariff;
impl PriceLookup for Tariff {
    fn price(&self, _: &str, _: &str, _: Timestamp) -> Option<Price> {
        panic!("must not charge the subscription rate")
    }
    fn api_price(&self, _: &str, model: &str, _: Timestamp) -> Option<Price> {
        (model == "m").then(|| Price {
            base: Rates {
                input: 2.0,
                ..Default::default()
            },
            ..Default::default()
        })
    }
}

fn at(s: i64) -> Timestamp {
    Timestamp::from_second(s).unwrap()
}
fn row(tokens: i64) -> Record {
    Record {
        provider: "codex".into(),
        provider_account: "ALICE".into(),
        agent: "codex".into(),
        model: "m".into(),
        input: tokens,
        status: 200,
        cost: Some(0.),
        ..Default::default()
    }
}
fn window(name: &str, used: f64, end: i64) -> Window {
    Window {
        name: name.into(),
        used,
        resets_at: Some(at(end)),
        ..Default::default()
    }
}
fn quota(windows: Vec<Window>) -> Card {
    Card {
        provider: "codex".into(),
        user: "alice".into(),
        kind: "subscription".into(),
        windows,
        ..Default::default()
    }
}
fn report<'a>(ledger: &'a Rows, store: &'a Store) -> Report<'a> {
    Report {
        ledger,
        prices: &Tariff,
        store,
        now: at(16000),
    }
}
fn fill(ledger: &Rows, store: &Store, card: &mut Card) {
    report(ledger, store)
        .fill(&mut [Target { card, id: "a" }])
        .unwrap();
}

#[test]
fn history_uses_last_read_per_line_and_stops_at_the_exclusive_end() {
    let store = Store::default();
    let five = window("5 hours", 20., 18000);
    let week = window("7 days", 25., 604800);
    let both = quota(vec![five.clone(), week.clone()]);
    store.observe("alice", both.clone(), at(1200));
    store.observe("alice", quota(vec![Window { used: 40., ..five }]), at(2400));
    store.observe("alice", quota(vec![Window { used: 60., ..week }]), at(3600));
    let rows = Rows(vec![
        (100, row(100)),
        (1300, row(100)),
        (2500, row(999)),
        (3100, row(999)),
    ]);
    let r = report(&rows, &store);
    let history = r.historical(&[both], at(1200), at(3600)).unwrap();
    assert_eq!(history.len(), 2);
    for (card, (when, tokens)) in history.iter().zip([(2400, 200), (1200, 100)]) {
        assert_eq!(card.read_at, Some(at(when)));
        assert_eq!(card.windows.len(), 1);
        let w = &card.windows[0];
        assert_eq!(w.routed.as_ref().unwrap().tokens, tokens);
        assert!(w.spend.is_none() && !w.holds.as_ref().unwrap().delta);
    }
    assert!(r.historical(&history, at(1200), at(1200)).is_err());
    assert!(r.historical(&history, at(1200), at(16001)).is_err());
}

fn around(boundary: Timestamp) -> [Timestamp; 3] {
    let tick = Duration::from_nanos(1);
    [boundary - tick, boundary, boundary + tick]
}

#[test]
fn history_excludes_later_payment_evidence_but_live_includes_now() {
    let store = Store::default();
    let mut card = quota(vec![window("5 hours", 50., 18000)]);
    store.observe("alice", card.clone(), at(1200));
    card.windows[0].used = 100.;
    store.observe("alice", card.clone(), at(2400));
    let rows = Rows(vec![(100, row(50)), (1300, row(50)), (3600, row(75))]);
    let r = report(&rows, &store);
    let boundary = at(3600);
    for end in around(boundary) {
        let result = r
            .historical(std::slice::from_ref(&card), at(1200), end)
            .unwrap();
        let w = &result[0].windows[0];
        assert_eq!(w.routed.as_ref().unwrap().tokens, 100);
        assert_eq!(w.holds.is_some(), end <= boundary, "end {end}: {w:?}");
        assert_eq!(w.holds_why, if end <= boundary { "" } else { "credits" });
    }
    let live = Report { now: at(3600), ..r };
    live.fill(&mut [Target {
        card: &mut card,
        id: "a",
    }])
    .unwrap();
    assert_eq!(card.windows[0].routed.as_ref().unwrap().tokens, 175);
    assert_eq!(card.windows[0].holds_why, "credits");
}

#[test]
fn history_checks_other_windows_until_the_end_of_the_period() {
    let store = Store::default();
    let five = window("5 hours", 25., 18000);
    let week = window("7 days", 50., 604800);
    store.observe("alice", quota(vec![week.clone()]), at(600));
    store.observe("alice", quota(vec![five.clone()]), at(1200));
    store.observe(
        "alice",
        quota(vec![Window {
            used: 100.,
            ..week.clone()
        }]),
        at(2400),
    );
    let rows = Rows(vec![(1000, row(50)), (3000, row(75))]);
    let r = report(&rows, &store);
    let cards = [quota(vec![five, week])];
    for end in around(at(3000)) {
        let paid = end > at(3000);
        let result = r.historical(&cards, at(600), end).unwrap();
        assert_eq!(result[0].read_at, Some(at(1200)));
        let w = &result[0].windows[0];
        assert_eq!(w.routed.as_ref().unwrap().tokens, 50);
        assert_eq!(w.holds_why, if paid { "credits" } else { "" }, "end {end}");
        assert_eq!(w.holds.is_none(), paid);
    }
}

#[test]
fn history_ignores_a_sibling_first_seen_dry_at_the_exclusive_end() {
    let store = Store::default();
    let card = quota(vec![window("5 hours", 25., 18000)]);
    store.observe("alice", card.clone(), at(1200));
    store.observe(
        "alice",
        quota(vec![window("7 days", 100., 604800)]),
        at(2400),
    );
    let rows = Rows(vec![(1000, row(50))]);
    let r = report(&rows, &store);
    let cards = [card];
    for end in around(at(2400)) {
        let result = r.historical(&cards, at(600), end).unwrap();
        let w = &result[0].windows[0];
        assert_eq!(w.routed.as_ref().unwrap().tokens, 50);
        if end > at(2400) {
            assert!(w.holds.is_none());
            assert_eq!(w.holds_why, "credits");
        } else {
            assert_eq!(w.holds.as_ref().unwrap().tokens, 200);
            assert!(w.holds_why.is_empty());
        }
    }
}

#[test]
fn direct_usage_deduplicates_before_costing_and_uses_the_served_api_price() {
    let mut c = quota(vec![window("5 hours", 25., 18000)]);
    let log = Record {
        source: "log".into(),
        response_id: "same".into(),
        ..row(1000)
    };
    let other = Record {
        response_id: "another".into(),
        model: "missing".into(),
        served: "m".into(),
        ..log.clone()
    };
    let rows = Rows(vec![
        (10, log),
        (
            20,
            Record {
                response_id: "same".into(),
                ..row(4000)
            },
        ),
        (30, other),
        (
            40,
            Record {
                account_id: "different".into(),
                ..row(10000)
            },
        ),
    ]);
    fill(&rows, &Store::default(), &mut c);
    let h = c.windows[0].holds.as_ref().unwrap();
    assert_eq!(
        (h.tokens, h.routed.calls, h.routed.direct_calls),
        (20000, 2, 1)
    );
    assert!(h.priced && (h.cost - 0.04).abs() < 1e-9);
}

#[test]
fn real_counts_survive_low_usage_and_a_dry_account() {
    let store = Store::default();
    let mut five = window("5 hours", 2., 18000);
    let full = window("Weekly", 100., 604800);
    let mut card = quota(vec![five.clone(), full.clone()]);
    let rows = Rows(vec![(100, row(100)), (1300, row(100))]);
    store.observe("alice", quota(vec![full.clone()]), at(1200));
    fill(&rows, &store, &mut card);
    assert_eq!(card.windows[0].holds_why, "low");
    assert_eq!(card.windows[0].routed.as_ref().unwrap().tokens, 200);
    five.used = 20.;
    let mut card = quota(vec![five, full]);
    fill(&rows, &store, &mut card);
    assert_eq!(card.windows[0].holds_why, "credits");
    assert_eq!(card.windows[0].routed.as_ref().unwrap().calls, 2);
}

#[test]
fn model_lists_and_pool_members_do_not_count_another_size() {
    let include = Window {
        models: vec!["m@32k".into()],
        ..window("5 hours", 20., 18000)
    };
    let exclude = Window {
        not_models: vec!["m@32k".into()],
        ..window("5 hours", 20., 18000)
    };
    let pool = Window {
        pool: "Claude".into(),
        models: vec!["listed".into()],
        ..window("5 hours", 20., 18000)
    };
    let specific = Window {
        pool: "Claude 2".into(),
        models: vec!["claude-2".into()],
        ..window("5 hours", 20., 18000)
    };
    let mut c = quota(vec![include, exclude, pool, specific]);
    let rows = Rows(
        ["M", "m@64k", "listed-high", "claude-2"]
            .into_iter()
            .enumerate()
            .map(|(i, model)| {
                (
                    100,
                    Record {
                        model: model.into(),
                        ..row(1 << i)
                    },
                )
            })
            .collect(),
    );
    fill(&rows, &Store::default(), &mut c);
    let actual: Vec<_> = c
        .windows
        .iter()
        .map(|w| w.routed.as_ref().unwrap().tokens)
        .collect();
    assert_eq!(actual, [1, 14, 4, 8]);
}
