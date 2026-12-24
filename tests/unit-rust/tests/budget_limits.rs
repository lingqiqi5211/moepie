use jiff::{Timestamp, tz::TimeZone};
use moepie_core::{
    budget::{Estimate, Limit, Limits, Period, Target},
    pricing::{Price, PriceLookup, Rates, Tier},
};

fn at(s: &str) -> Timestamp {
    s.parse().unwrap()
}
#[test]
fn local_midnight_monday_month_end_and_fixed_cycles_have_distinct_boundaries() {
    let zone = TimeZone::get("America/New_York").unwrap();
    for (period, now, start, reset) in [
        (
            Period::Day,
            "2026-03-08T12:00Z",
            "2026-03-08T05:00Z",
            "2026-03-09T04:00Z",
        ),
        (
            Period::Day,
            "2026-11-01T12:00Z",
            "2026-11-01T04:00Z",
            "2026-11-02T05:00Z",
        ),
        (
            Period::Week,
            "2026-03-09T03:59:59.999999999Z",
            "2026-03-02T05:00Z",
            "2026-03-09T04:00Z",
        ),
        (
            Period::Week,
            "2026-03-09T04:00Z",
            "2026-03-09T04:00Z",
            "2026-03-16T04:00Z",
        ),
        (
            Period::Month,
            "2024-03-01T04:59Z",
            "2024-02-01T05:00Z",
            "2024-03-01T05:00Z",
        ),
        (
            Period::Month,
            "2027-01-01T04:59Z",
            "2026-12-01T05:00Z",
            "2027-01-01T05:00Z",
        ),
    ] {
        let w = Limit {
            period,
            ..Default::default()
        }
        .window(at(now), &zone)
        .unwrap();
        assert_eq!((w.start, w.reset), (at(start), at(reset)), "{now}");
    }
    let anchor = at("2026-03-08T05:00:00.1Z");
    for (period, seconds) in [(Period::Days, 86400), (Period::Hours, 18000)] {
        let limit = Limit {
            period,
            days: 1,
            hours: 5,
            since: Some(anchor),
            ..Default::default()
        };
        let boundary = anchor
            .checked_add(std::time::Duration::from_secs(seconds))
            .unwrap();
        for now in [
            Timestamp::UNIX_EPOCH,
            anchor,
            Timestamp::from_nanosecond(boundary.as_nanosecond() - 1).unwrap(),
        ] {
            let w = limit.window(now, &zone).unwrap();
            assert_eq!((w.start, w.reset), (anchor, boundary));
        }
        assert_eq!(limit.window(boundary, &zone).unwrap().start, boundary);
    }
    let epoch = Limit {
        period: Period::Hours,
        hours: 1,
        ..Default::default()
    };
    assert_eq!(
        epoch.window(anchor, &zone).unwrap().start,
        at("2026-03-08T05:00Z")
    );
}

#[test]
fn calendar_reset_ignores_anchors_outside_the_current_window() {
    let now = at("2026-12-16T12:00Z");
    let start = at("2026-12-01T00:00Z");
    let reset = at("2027-01-01T00:00Z");
    for since in [at("2026-11-30T23:59Z"), reset, at("2027-01-01T00:01Z")] {
        let limit = Limit {
            period: Period::Month,
            since: Some(since),
            tokens: 1,
            ..Default::default()
        };
        let window = limit.window(now, &TimeZone::UTC).unwrap();
        assert_eq!(
            (window.start, window.reset),
            (start, reset),
            "since {since}"
        );
    }
}

#[test]
fn ten_days_and_five_hours_keep_the_same_instants_across_three_zones_and_dst() {
    let ny = TimeZone::get("America/New_York").unwrap();
    let zones = [
        ny.clone(),
        TimeZone::UTC,
        TimeZone::fixed(jiff::tz::Offset::constant(8)),
    ];
    let hour: i128 = 3_600_000_000_000;
    for (period, since, cycle, late, completed) in [
        (
            Period::Days,
            at("2026-10-30T15:30-04:00"),
            240,
            57 * 24 + 3,
            5,
        ),
        (Period::Hours, at("2026-10-31T23:10-04:00"), 5, 24 * 7, 33),
    ] {
        let limit = Limit {
            period,
            days: 10,
            hours: 5,
            tokens: 1,
            since: Some(since),
            ..Default::default()
        };
        let instant = |delta| Timestamp::from_nanosecond(since.as_nanosecond() + delta).unwrap();
        let duration = cycle * hour;
        for (delta, n) in [
            (-hour, 0),
            (0, 0),
            (duration - 1, 0),
            (duration, 1),
            (late * hour, completed),
        ] {
            for zone in &zones {
                let w = limit.window(instant(delta), zone).unwrap();
                assert_eq!(w.start, instant(n * duration));
                assert_eq!(w.reset, instant((n + 1) * duration));
            }
        }
        if period == Period::Hours {
            let at_midnight = instant(24 * hour - hour / 60);
            assert_eq!(
                limit.window(at_midnight, &ny).unwrap().start,
                instant(20 * hour)
            );
        } else {
            let day = Limit { days: 1, ..limit };
            let w = day.window(instant(49 * hour), &ny).unwrap();
            assert_eq!(w.reset, instant(72 * hour));
            assert_eq!(ny.to_datetime(w.reset).hour(), 14);
            assert_eq!(ny.to_datetime(w.reset).minute(), 30);
        }
    }
}

#[test]
fn edits_preserve_cycles_reject_duplicate_windows_and_reset_one_or_all() {
    let a = at("2026-12-01T05:00Z");
    let b = at("2026-12-01T06:30Z");
    let mut limits = Limits::new([]).unwrap();
    assert!(limits.reset(None, a).is_err());
    let mut cap = Limit {
        period: Period::Days,
        days: 5,
        hours: 4,
        tokens: 100,
        cost: 1.23456,
        since: Some(b),
        ..Default::default()
    };
    limits.set(0, cap, a).unwrap();
    cap.tokens = 200;
    limits.set(0, cap, b).unwrap();
    let first = limits.as_slice()[0];
    assert_eq!((first.since, first.cost, first.hours), (Some(a), 1.2346, 0));
    cap.period = Period::Hours;
    limits.set(0, cap, b).unwrap();
    assert_eq!(limits.as_slice()[0].since, Some(b));
    assert!(limits.set(1, cap, b).is_err());
    assert!(limits.set(2, cap, a).is_err());
    for p in [Period::Day, Period::Week, Period::Month, Period::Days] {
        cap.period = p;
        limits.set(limits.as_slice().len(), cap, a).unwrap();
    }
    assert_eq!(limits.as_slice().len(), 5);
    cap.days = 10;
    assert!(limits.set(5, cap, a).is_err());
    limits.reset(Some(1), b).unwrap();
    assert_eq!(limits.as_slice()[2].since, None);
    let day = limits.as_slice()[1].window(b, &TimeZone::UTC).unwrap();
    assert_eq!((day.start, day.reset), (b, at("2026-12-02T00:00Z")));
    limits.reset(None, b).unwrap();
    assert!(limits.as_slice().iter().all(|l| l.since == Some(b)));
    limits.set(0, Limit::default(), a).unwrap();
    assert_eq!(limits.as_slice().len(), 4);
    let json = serde_json::to_vec(&limits).unwrap();
    assert_eq!(Limits::read(Ok(&json)).unwrap(), limits);
    for input in [
        "",
        "null",
        r#"[{"tokenz":1}]"#,
        r#"[{"cost":-2}]"#,
        r#"[{"tokens":1,"period":"hours","hours":8761}]"#,
        r#"[{"tokens":1,"period":"days","days":3651}]"#,
        r#"[{"tokens":1,"since":"bad"}]"#,
    ] {
        assert!(Limits::read(Ok(input.as_bytes())).is_err(), "{input}");
    }
}

#[test]
fn rounded_limits_agree_on_read_and_edit_and_tiny_edits_cannot_remove_a_cap() {
    let amount = |cost| Limit {
        cost,
        ..Default::default()
    };
    let mut caps = Limits::new([amount(0.12345)]).unwrap();
    assert_eq!(caps.as_slice(), &[amount(0.1235)]);
    assert_eq!(Limits::read(Ok(br#"[{"cost":0.12345}]"#)).unwrap(), caps);
    assert!(
        Limits::new([amount(0.000049)])
            .unwrap()
            .as_slice()
            .is_empty()
    );
    assert!(
        Limits::read(Ok(br#"[{"cost":0.000049}]"#))
            .unwrap()
            .as_slice()
            .is_empty()
    );
    let now = Timestamp::UNIX_EPOCH;
    for cost in [0.000049, f64::MAX, -0.000001] {
        assert!(caps.set(0, amount(cost), now).is_err());
        assert_eq!(caps.as_slice(), &[amount(0.1235)]);
    }
    caps.set(0, amount(0.00005), now).unwrap();
    assert_eq!(caps.as_slice(), &[amount(0.0001)]);
    caps.set(0, amount(0.), now).unwrap();
    assert!(caps.as_slice().is_empty());
}

struct Catalog;
fn price(input: f64) -> Price {
    Price {
        base: Rates {
            input,
            ..Default::default()
        },
        ..Default::default()
    }
}
impl PriceLookup for Catalog {
    fn price(&self, p: &str, m: &str, _: Timestamp) -> Option<Price> {
        match (p, m) {
            ("a", "m1") => Some(price(1000.)),
            ("b", "m2") => Some(price(1.)),
            ("b", "free") => Some(price(0.)),
            ("b", "tier") => Some(Price {
                tiers: vec![Tier {
                    above: 200000,
                    rates: price(4.).base,
                }],
                ..price(2.)
            }),
            _ => None,
        }
    }
}
#[test]
fn one_target_reserves_the_higher_price_of_its_two_names_in_either_order() {
    for models in [["m2", "tier"], ["tier", "m2"]] {
        let target = Target {
            provider: "b",
            models: &models,
        };
        let estimate = Estimate {
            targets: &[target],
            body_bytes: 400,
            ..Default::default()
        };
        assert_eq!(
            estimate.per_token(&Catalog, Timestamp::UNIX_EPOCH).unwrap(),
            2e-6
        );
    }
}

#[test]
fn reservation_prices_use_reachable_ids_then_highest_served_then_thirty() {
    let now = at("2026-12-01T05:00Z");
    let cheap = Target {
        provider: "b",
        models: &["renamed", "m2"],
    };
    let dear = Target {
        provider: "a",
        models: &["m1"],
    };
    let mystery = Target {
        provider: "a",
        models: &["x"],
    };
    let served = [price(1.), price(1000.)];
    let quote = |model: &str, targets: &[Target<'_>], bytes: i64| {
        Estimate {
            model,
            targets,
            body_bytes: bytes,
            served: &served,
        }
        .per_token(&Catalog, now)
        .unwrap()
    };
    for m in ["m2", "m2[1m]", "m2:high", "group/low", "low"] {
        assert_eq!(quote(m, &[cheap], 0), 1e-6);
    }
    assert_eq!(quote("b/m2:high[1m]", &[], 12), 1e-6);
    assert_eq!(quote("b/free", &[], -1), 0.);
    assert_eq!(quote("group/mix", &[dear, cheap], 0), 0.001);
    assert_eq!(quote("group/mix", &[mystery, cheap], 0), 0.001);
    for m in ["", "unknown", "x/y"] {
        assert_eq!(quote(m, &[], 0), 0.001);
    }
    assert_eq!(Estimate::default().per_token(&Catalog, now).unwrap(), 30e-6);
    assert_eq!(quote("b/tier", &[], 800003), 2e-6);
    assert_eq!(quote("b/tier", &[], 800004), 4e-6);
}
