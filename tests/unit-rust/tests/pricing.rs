use jiff::Timestamp;
use moepie_core::pricing::{Charge, Peak, Price, PriceLookup, Rates, Tier, Tokens};

#[test]
fn weekday_peaks_observe_split_hours_weekends_and_chinese_holidays() {
    for (day, deep, weekday) in [
        ("2026-09-24", true, true),
        ("2026-09-25", false, true),
        ("2026-09-26", false, false),
        ("2026-02-16", false, true),
        ("2026-10-07", false, true),
        ("2027-01-01", false, true),
        ("2027-02-04", true, true),
        ("2027-02-05", false, true),
        ("2027-02-12", false, true),
        ("2027-02-14", false, false),
        ("2027-02-15", true, true),
        ("2027-04-05", false, true),
        ("2027-05-05", false, true),
        ("2027-06-09", false, true),
        ("2027-09-15", false, true),
        ("2027-10-01", false, true),
        ("2027-10-07", false, true),
        ("2027-10-08", true, true),
        ("2028-02-07", true, true),
    ] {
        for hour in 0..24 {
            let at = format!("{day}T{hour:02}:00:00Z").parse().unwrap();
            let peak = (1..4).contains(&hour) || (6..10).contains(&hour);
            assert_eq!(Peak::DeepSeek.active(at), deep && peak);
            assert_eq!(Peak::Weekdays.active(at), weekday && peak);
            assert!(!Peak::None.active(at));
        }
    }
}

#[test]
fn unordered_tiers_choose_the_highest_threshold_below_the_prompt() {
    let tier = |above, input| Tier {
        above,
        rates: Rates {
            input,
            ..Rates::default()
        },
    };
    let price = Price {
        tiers: vec![tier(100, 5.), tier(300, 8.), tier(200, 3.)],
        ..Price::default()
    };
    assert_eq!(price.at(300, Timestamp::UNIX_EPOCH).input, 3.);
    assert_eq!(price.at(301, Timestamp::UNIX_EPOCH).input, 8.);
}

#[test]
fn whole_prompt_tier_and_hourly_write_split_apply_after_scaling() {
    let at = "2026-12-21T09:00:00+08:00".parse().unwrap();
    let rates = Rates {
        input: 2.,
        output: 6.,
        cache_read: 0.5,
        cache_write: 2.5,
        cache_write_1h: 0.,
    };
    let mut p = Price {
        base: rates,
        peak: Peak::Weekdays,
        tiers: vec![
            Tier {
                above: 100,
                rates: Rates {
                    input: 4.,
                    output: 9.,
                    cache_read: 1.,
                    cache_write: 5.,
                    cache_write_1h: 0.,
                },
            },
            Tier { above: 99, rates },
        ],
    }
    .scaled(1.5);
    let t = Tokens {
        input: 90,
        output: 3,
        read: 5,
        write: 5,
        hourly: 7,
    };
    assert_eq!(
        t.cost(&p, at).cost_usd,
        Some((180. + 18. + 2.5 + 12.5) * 3. / 1e6)
    );
    p.one_hour_for("vendor/CLAUDE");
    assert_eq!(
        t.cost(&p, at).cost_usd,
        Some((180. + 18. + 2.5 + 20.) * 3. / 1e6)
    );
    let t = Tokens {
        read: 6,
        hourly: 2,
        ..t
    };
    assert_eq!(
        t.cost(&p, at),
        Charge {
            cost_usd: Some((360. + 27. + 6. + 15. + 16.) * 3. / 1e6),
            cache_saved_usd: 54. / 1e6
        }
    );
    p.base.cache_write_1h = 1.0;
    p.one_hour_for("claude");
    assert_eq!(p.base.cache_write_1h, 1.0);
}

struct Table;
impl PriceLookup for Table {
    fn price(&self, provider: &str, model: &str, _: Timestamp) -> Option<Price> {
        let input = match (provider, model) {
            ("plan", "known") => 12.,
            (_, "known") => 1.,
            (_, "other") => 2.,
            (_, "free") => 0.,
            _ => return None,
        };
        Some(Price {
            base: Rates {
                input,
                ..Rates::default()
            },
            ..Price::default()
        })
    }
}

#[test]
fn own_then_recorded_then_served_then_effort_family() {
    let tokens = Tokens {
        input: 1_000_000,
        read: 1,
        ..Tokens::default()
    };
    let quote = |model, served, own| {
        tokens.quote(
            &Table,
            moepie_core::pricing::BillingModel {
                provider: "plan",
                model,
                served,
            },
            Timestamp::UNIX_EPOCH,
            own,
        )
    };
    assert_eq!(
        quote("known", "other", Some(0.)),
        Charge {
            cost_usd: Some(0.),
            cache_saved_usd: 0.
        }
    );
    assert_eq!(quote("known", "other", None).cost_usd, Some(12.));
    assert_eq!(quote("known-extra-low", " other ", None).cost_usd, Some(2.));
    assert_eq!(quote("known-high", "", None).cost_usd, Some(12.));
    assert_eq!(quote("alias", "free", None).cost_usd, Some(0.));
    assert_eq!(quote("never", "", None).cost_usd, None);
}
