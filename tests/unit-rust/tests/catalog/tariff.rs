//! Integration cases for the shared ledger contract.
use jiff::{Timestamp, tz::TimeZone};
use moepie_core::{
    catalog::{
        Live, Metadata, Model, Preferences, Snapshot,
        tariff::{PriceBook, openrouter_pricing},
    },
    pricing::{Peak, Price, PriceLookup},
    providers::{ProviderSet, ProviderSettings},
};
use serde_json::{json, value::to_raw_value};
use std::collections::HashMap;
fn at(time: &str) -> Timestamp {
    time.parse().unwrap()
}
const API:&[u8]=br#"{"vendor":{"api":"https://local.invalid/api/v1","models":{"zero":{"cost":{"input":0,"output":0}},"vend":{"cost":{"input":7,"output":8}},"claude-a":{"cost":{"input":1.2,"output":3,"cache_write":1.5,"cache_read":0.02,"tiers":[{"tier":{"type":"context","size":8000},"input":4}]}}}},"openai":{"models":{"gpt-5.5":{"cost":{"input":5,"output":30,"cache_read":0.5}},"gpt-5.5-mini":{"cost":{"input":1,"output":4}}}},"opencode":{"models":{"bonus-free":{"cost":{"input":0,"output":0}}}}}"#;
fn book(ps: Vec<ProviderSettings>, prefs: &Preferences) -> PriceBook {
    let set = ProviderSet {
        version: 1,
        providers: ps,
    };
    let db = Metadata::parse(API, None).unwrap();
    let live = HashMap::from([(
        "opencode-go".into(),
        Live {
            models: vec![Model {
                id: "bonus-free".into(),
                free: true,
                ..Model::default()
            }],
            ..Live::default()
        },
    )]);
    let (s, db) = Snapshot::build_shared(&set, prefs, db, &live, Timestamp::UNIX_EPOCH).unwrap();
    PriceBook::new(db, &set, prefs, &s, TimeZone::UTC)
}
#[test]
fn price_windows_history_and_override_precedence() {
    let mut p = ProviderSettings::new("new");
    p.history
        .insert("was".into(), to_raw_value(&["old"]).unwrap());
    p.billing
        .insert("priceRate".into(), to_raw_value(&2).unwrap());
    p.billing.insert("rateWindows".into(),to_raw_value(&json!([{"days":[4],"start":"22:00","end":"08:00","rate":0.5},{"start":"00:00","end":"01:00","rate":3}])).unwrap());
    let mut s:Preferences=serde_json::from_str(r#"{"modelPrices":{"new/m":{"input":6,"output":9,"cache_read":0,"cache_write":0},"new/*":{"input":3,"output":4,"cache_read":0,"cache_write":0},"*/m":{"input":2,"output":4,"cache_read":0,"cache_write":0},"new/bad":{"input":6},"new/invalid":{"input":5,"output":9,"cache_read":0,"cache_write":0,"tiers":[{"above":200},{"above":199}]}}}"#).unwrap();
    let b = book(vec![p.clone()], &s);
    let fri = at("2026-12-25T00:30:00Z");
    let end = at("2026-12-25T08:00:00Z");
    assert_eq!(b.price("old", "m", fri).unwrap().base.input, 3.);
    assert_eq!(b.price("old", "m", end).unwrap().base.input, 6.);
    assert_eq!(b.price("absent", "M", end).unwrap().base.input, 2.);
    for m in ["other", "bad", "invalid"] {
        assert_eq!(b.price("old", m, end).unwrap().base.input, 3.);
    }
    s.model_prices.clear();
    let after = book(vec![p, ProviderSettings::new("old")], &s);
    assert_eq!(after.price("old", "gpt-5.5", end).unwrap().base.input, 5.);
    assert_eq!(after.price("new", "gpt-5.5", end).unwrap().base.input, 10.);
    assert_eq!(b.price("new", "gpt-5.5", end).unwrap().base.input, 3.);
}
#[test]
fn vendor_endpoint_alias_free_and_unpriced_are_distinct() {
    let mut vendor = ProviderSettings::new("signed");
    vendor.endpoints.chat = Some("https://LOCAL.invalid/api/v1/".into());
    let mut named = vendor.clone();
    named.id = "relay".into();
    named
        .discovery
        .insert("catalog".into(), to_raw_value("other").unwrap());
    let mut sub = vendor.clone();
    sub.id = "sub".into();
    sub.account_only = true;
    let s: Preferences = serde_json::from_str(
        r#"{"modelIDs":{"signed/alias":"vend"},"modelSameAs":{"relay/acme":"gpt-5.5"}}"#,
    )
    .unwrap();
    let b = book(vec![vendor, named, sub], &s);
    let time = Timestamp::UNIX_EPOCH;
    assert_eq!(b.price("signed", "zero", time), Some(Price::default()));
    for pid in ["relay", "sub", "unknown"] {
        assert_eq!(b.price(pid, "zero", time), None);
    }
    assert_eq!(b.price("signed", "alias", time).unwrap().base.input, 7.);
    assert_eq!(b.price("relay", "acme", time).unwrap().base.output, 30.);
    assert_eq!(
        b.price("sub", "gpt-5.5-extra-high", time)
            .unwrap()
            .base
            .input,
        5.
    );
    let q = b.price("signed", "claude-a", time).unwrap();
    assert_eq!(
        (
            q.base.cache_write_1h,
            q.tiers[0].above,
            q.tiers[0].rates.cache_write_1h,
            q.tiers[0].rates.output
        ),
        (2.4, 8000, 8., 3.)
    );
    let r = openrouter_pricing(&q);
    assert_eq!(r["prompt"], "0.0000012");
    assert_eq!(r["input_cache_read"], "0.00000002");
    assert_eq!(openrouter_pricing(&Price::default()).len(), 2);
}
#[test]
fn zen_bonus_is_free_for_offers_and_go_retains_the_billing_peak() {
    let go = ProviderSettings::from_preset("opencode-go", None).unwrap();
    let mut custom = go.clone();
    custom.id = "custom".into();
    custom.endpoints = Default::default();
    custom.endpoints.chat = Some("https://opencode.ai/inference/gone/v1".into());
    let s:Preferences=serde_json::from_str(r#"{"modelPrices":{"*/deepseek-v4.1-flash":{"input":1,"output":3,"cache_read":0,"cache_write":0}}}"#).unwrap();
    let b = book(vec![go, custom], &s);
    let t = Timestamp::UNIX_EPOCH;
    assert_eq!(b.price("opencode-go", "bonus-free", t), None);
    assert_eq!(
        b.offered_price("opencode-go", "bonus-free", t),
        Some(Price::default())
    );
    for (id, peak) in [
        ("opencode-go", Peak::Weekdays),
        ("custom", Peak::None),
        ("deepseek", Peak::DeepSeek),
    ] {
        assert_eq!(b.price(id, "deepseek-v4.1-flash", t).unwrap().peak, peak);
    }
}
