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
fn damaged_user_tiers_never_override_a_valid_price_with_zero() {
    let mut prefs = Preferences::default();
    let base = json!({"input":2,"output":3,"cache_read":1,"cache_write":4});
    let mut good = base.clone();
    good["tiers"] = json!([{"above":200,"input":9,"output":4,"cache_read":1,"cache_write":4}]);
    prefs.set_price("*/demo", Some(base)).unwrap();
    prefs.set_price("relay/demo", Some(good.clone())).unwrap();
    for part in [
        "input",
        "output",
        "cache_read",
        "cache_write",
        "cache_write_1h",
    ] {
        let mut broken = good.clone();
        broken["tiers"][0][part] = json!(null);
        prefs
            .model_prices
            .insert("relay/demo".into(), to_raw_value(&broken).unwrap());
        let price = book(vec![], &prefs)
            .price("relay", "demo", Timestamp::UNIX_EPOCH)
            .unwrap();
        assert!(price.tiers.is_empty(), "{part}");
        assert!(prefs.set_price("relay/demo", Some(broken)).is_err());
    }
}
#[test]
fn peer_prices_precede_maker_prices_but_yield_to_local_overrides() {
    let mut p = ProviderSettings::from_preset("remote-magpie", None).unwrap();
    p.id = "peer".into();
    p.endpoints.chat = Some("http://peer.invalid/v1".into());
    p.billing
        .insert("priceRate".into(), to_raw_value(&2).unwrap());
    let set = ProviderSet {
        version: 1,
        providers: vec![p],
    };
    let mut prefs = Preferences::default();
    prefs
        .model_ids
        .insert("peer/alias".into(), "gpt-5.5".into());
    let now = Timestamp::UNIX_EPOCH;
    let live = HashMap::from([(
        "peer".into(),
        Live {
            models: vec![Model {
                id: "gpt-5.5".into(),
                cost: Some(
                    to_raw_value(
                        &json!({"input":3,"cache_read":0.5,"tiers":[{"above":4096,"output":10}]}),
                    )
                    .unwrap(),
                ),
                ..Default::default()
            }],
            ..Default::default()
        },
    )]);
    let make = |prefs: &Preferences| {
        let (s, db) =
            Snapshot::build_shared(&set, prefs, Metadata::parse(API, None).unwrap(), &live, now)
                .unwrap();
        PriceBook::new(db, &set, prefs, &s, TimeZone::UTC)
    };
    let price = make(&prefs).price("peer", "alias", now).unwrap();
    assert_eq!(price.base.input, 6.);
    assert_eq!(price.tiers[0].rates.output, 20.);
    assert_eq!(price.tiers[0].rates.cache_read, 1.);
    prefs.model_prices.insert(
        "peer/alias".into(),
        to_raw_value(&json!({"input":4,"output":1,"cache_read":0,"cache_write":0})).unwrap(),
    );
    assert_eq!(
        make(&prefs).price("peer", "alias", now).unwrap().base.input,
        4.
    );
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
fn plugin_only_endpoints_fall_back_to_billing_identity() {
    let cases = [
        ("commandcode-plan", Peak::Weekdays),
        ("deepseek", Peak::DeepSeek),
        ("opencode-go", Peak::Weekdays),
    ];
    let mut ps = vec![];
    for (id, _) in &cases {
        let mut p = ProviderSettings::new(*id);
        p.endpoints.chat = Some(format!("plugin://{id}/v1"));
        ps.push(p);
    }
    let mut mixed = ps[0].clone();
    mixed.id = "mirror".into();
    mixed.preset = Some("commandcode-plan".into());
    mixed.endpoints.anthropic = Some("https://mirror.invalid".into());
    ps.push(mixed);
    let prefs:Preferences=serde_json::from_str(r#"{"modelPrices":{"*/deepseek-v4-pro":{"input":1,"output":2,"cache_read":0,"cache_write":0}}}"#).unwrap();
    let b = book(ps, &prefs);
    for (id, peak) in cases.into_iter().chain([("mirror", Peak::None)]) {
        assert_eq!(
            b.price(id, "deepseek-v4-pro", Timestamp::UNIX_EPOCH)
                .unwrap()
                .peak,
            peak,
            "{id}"
        );
    }
}
#[test]
fn fast_contexts_and_effort_lookalikes_do_not_invent_prices() {
    let providers = ["grok", "cursor"].map(|id| {
        let mut p = ProviderSettings::new(id);
        p.account_only = true;
        p
    });
    let set = ProviderSet {
        version: 1,
        providers: providers.into(),
    };
    let prefs = Preferences::default();
    let t = Timestamp::UNIX_EPOCH;
    let db=Metadata::parse(br#"{"xai":{"models":{"grok-4.7":{"cost":{"input":2}}}},"openai":{"models":{"gpt-5.1-codex":{"cost":{"input":1}}}},"google":{"models":{"gemini-4-argon":{"cost":{"input":3}}}}}"#,None).unwrap();
    let (s, db) = Snapshot::build_shared(&set, &prefs, db, &HashMap::new(), t).unwrap();
    let b = PriceBook::new(db, &set, &prefs, &s, TimeZone::UTC);
    for (agent, id) in [("grok", "grok-4.7-build-fast"), ("cursor", "grok-4.7-fast")] {
        for suffix in ["", "@200k", "@128000"] {
            assert_eq!(
                b.price(agent, &format!("{id}{suffix}"), t)
                    .unwrap()
                    .base
                    .input,
                4.
            );
        }
        for suffix in ["@foo", "@", "@k", "@1m", "@1@2"] {
            assert_eq!(b.price(agent, &format!("{id}{suffix}"), t), None);
        }
    }
    for id in [
        "grok-4.7-trial",
        "grok-4.7-tiered",
        "gpt-5.1-codex-max",
        "gpt-5.1-codex-none",
        "gemini-4-argon-trialx",
        "gemini-4-argon-tiered-fast",
    ] {
        assert_eq!(b.price("other", id, t), None, "{id}");
    }
    assert_eq!(
        b.price("other", "gemini-4-argon-tiered-high", t)
            .unwrap()
            .base
            .input,
        3.
    );
}
#[test]
fn bedrock_region_after_a_relay_prefix_uses_the_vendor_price() {
    let mut p = ProviderSettings::new("relay");
    p.discovery
        .insert("catalog".into(), to_raw_value("amazon-bedrock").unwrap());
    let set = ProviderSet {
        version: 1,
        providers: vec![p],
    };
    let prefs = Preferences::default();
    let db = Metadata::parse(br#"{"amazon-bedrock":{"models":{"anthropic.claude-opus-4-5":{"cost":{"input":5,"output":25}}}}}"#,None).unwrap();
    let now = Timestamp::UNIX_EPOCH;
    let (s, db) = Snapshot::build_shared(&set, &prefs, db, &HashMap::new(), now).unwrap();
    let b = PriceBook::new(db, &set, &prefs, &s, TimeZone::UTC);
    assert_eq!(
        b.price("relay", "relay-us.anthropic.claude-opus-4-5", now)
            .map(|q| q.base.input),
        Some(5.)
    );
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
    assert_eq!(
        b.offered_price("opencode-go", "Bonus-Free", t),
        Some(Price::default())
    );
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
