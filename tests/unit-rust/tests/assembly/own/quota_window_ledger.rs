//! Real ledger, legacy quota files and all three HTTP identities, on the same listener.
use super::*;
use moepie_core::{
    clock::TimeZone,
    usage::{Record, SqliteLedger},
};

fn instant() -> Timestamp {
    Timestamp::from_second(SystemClock.now().as_second() - 120).unwrap()
}
fn plus(at: Timestamp, secs: i64) -> Timestamp {
    Timestamp::from_second(at.as_second() + secs).unwrap()
}
fn entry(at: Timestamp, input: i64) -> Record {
    Record {
        agent: "synthetic".into(),
        provider: "pool".into(),
        provider_account: "NORTH".into(),
        model: "m".into(),
        status: 200,
        input,
        ..Record::start(at, &TimeZone::UTC)
    }
}
fn seed(h: &TestSandbox, at: Timestamp, windows: Value, history: Value, records: Vec<Record>) {
    pool(h);
    let at = at.to_string();
    fs::write(
        h.path("quotas.json"),
        json!({"pool/north":{
            "at":at, "quota":{"provider":"pool","user":"North","readAt":at,"windows":windows}
        }})
        .to_string(),
    )
    .unwrap();
    fs::write(
        h.path("quota-history.json"),
        json!({"pool|north":history}).to_string(),
    )
    .unwrap();
    let db = SqliteLedger::open(&h.path("v2")).unwrap();
    for r in records {
        db.try_append(r.recorded().unwrap()).unwrap();
    }
    db.close().unwrap();
}
async fn kept(h: &TestSandbox) -> Value {
    let s = TestServer::start(h, environment()).await;
    let rows = reply(s.request(Method::GET, KEPT), 200).await;
    s.end().await;
    rows["data"][0]["windows"][0].clone()
}

#[tokio::test]
async fn f1c_ledger_caps_the_report_at_read_time_and_never_enriches_a_held_reply_or_cache() {
    let h = shared();
    let at = instant();
    let start = plus(at, -3600);
    let reset = plus(start, 5 * 3600).to_string();
    let window = json!({"name":"5 hours","used":25,"resetsAt":reset});
    let rows = vec![
        entry(plus(start, -1), 999),
        Record {
            caller_key_id: "other".into(),
            cache_read: 21,
            cache_write: 19,
            output: 5,
            ..entry(start, 95)
        },
        Record {
            provider_account: String::new(),
            host: "example.invalid as North".into(),
            ..entry(at, 200)
        },
        Record {
            provider_account: "South".into(),
            ..entry(at, 999)
        },
        Record {
            rejected: true,
            ..entry(at, 999)
        },
        Record {
            source: "reported".into(),
            ..entry(at, 999)
        },
        Record {
            source: "probe".into(),
            ..entry(at, 999)
        },
        Record {
            provider: "elsewhere".into(),
            ..entry(at, 999)
        },
        entry(plus(at, 1), 999),
    ];
    seed(
        &h,
        at,
        json!([window, {"name":"Weekly","used":25}]),
        json!({}),
        rows,
    );
    let s = TestServer::start(&h, environment()).await;
    let keys = s.control.keys();
    let id = keys
        .add("quota-window", NewKey::Custom(KEY))
        .unwrap()
        .key
        .id;
    let owner = reply(s.request(Method::GET, KEPT), 200).await;
    let free = reply(s.remote(KEPT).bearer_auth(KEY), 200).await;
    for edit in [Edit::Models(vec!["pool/*".into()]), Edit::Quotas(true)] {
        keys.edit(&id, &keys.list().unwrap().revision, edit, SystemClock.now())
            .unwrap();
    }
    let held = reply(s.remote(KEPT).bearer_auth(KEY), 200).await;
    let live_held = reply(s.remote("/v1/magpie/quotas").bearer_auth(KEY), 200).await;
    let after = reply(s.request(Method::GET, KEPT), 200).await;
    let raw = reply(s.request(Method::GET, CARDS), 200).await;
    s.end().await;
    let win = &owner["data"][0]["windows"][0];
    assert_eq!(
        win["routed"],
        json!({"calls":2,"tokens":300,"cacheRead":21,"cacheWrite":19,"since":start.to_string()})
    );
    assert_eq!(
        win["holds"],
        json!({"tokens":1200,"priced":false,"used":25.0,"routed":win["routed"],"since":start.to_string()})
    );
    assert_eq!(owner["data"][0]["windows"][1]["holdsWhy"], "clock");
    assert_eq!(owner["data"][0]["windows"][1]["spendWhy"], "few");
    assert_eq!(free, owner);
    assert_eq!(after, owner);
    for response in [&held, &live_held, &raw] {
        let windows = response["data"][0]["windows"].as_array().unwrap();
        assert_eq!(windows.len(), 2);
        for w in windows {
            assert_eq!(w["used"], 25.0);
            for field in ["holds", "holdsWhy", "routed", "spend", "spendWhy"] {
                assert!(w.get(field).is_none(), "{field} on {response}");
            }
        }
    }
    assert_eq!(kept(&h).await, *win);
    assert!(
        !fs::read_to_string(h.path("quotas.json"))
            .unwrap()
            .contains("routed")
    );
}

#[tokio::test]
async fn f1c_late_ledger_uses_a_delta_but_retains_the_entire_routed_count() {
    let h = shared();
    let at = instant();
    let reset = plus(at, 3600).to_string();
    let first = plus(at, -1800);
    let window = json!({"name":"7 days","used":60,"resetsAt":reset});
    let history = json!({"7 days":[{"at":first.to_string(),"left":60,"resetsAt":reset}]});
    let records = vec![
        Record {
            source: "reported".into(),
            ..entry(plus(at, -7 * 86400), 1)
        },
        entry(first, 3000),
        entry(at, 6000),
        entry(plus(at, 1), 9000),
    ];
    seed(&h, at, json!([window]), history, records);
    let w = kept(&h).await;
    assert_eq!(w["routed"]["tokens"], 9000, "{w}");
    assert_eq!(w["holds"]["routed"]["tokens"], 6000);
    assert_eq!(w["holds"]["delta"], true);
    assert_eq!(w["holds"]["tokens"], 30000);
    assert_eq!(w["holds"]["since"], first.to_string());
    assert!(w.get("holdsWhy").is_none());
}

// Same pattern as the legacy shared-week example. Thirty local points and
// seventy outside points must scale the thirty calls by 100/30, not 100/100.
#[tokio::test]
async fn f1c_shared_week_excludes_outside_consumption_and_rejects_a_lagging_card() {
    let start = plus(instant(), -166 * 3600);
    let end = plus(start, 7 * 86400).to_string();
    let t = |mins: i64| plus(start, mins * 60);
    let mut rows = vec![entry(t(-60), 1)];
    let mut points = Vec::new();
    let mut left = 100;
    let mut read = |minute, fall| {
        left -= fall;
        points.push(json!({"at":t(minute).to_string(),"left":left,"start":start.to_string(),"resetsAt":end}));
    };
    read(0, 0);
    for day in 0..7 {
        let morning = day * 1440 + 120;
        if day < 6 {
            for i in 0..5 {
                let minute = morning + 20 * i;
                rows.push(Record {
                    ms: 60000,
                    ..entry(t(minute + 1), 10000)
                });
                read(minute, 0);
                read(minute + 5, 1);
            }
        }
        read(morning + 480, 0);
        for i in 1..=10 {
            read(morning + 480 + 10 * i, 1);
        }
    }
    let at = t(6 * 1440 + 700);
    for used in [100, 70] {
        let h = shared();
        let w = json!({"name":"7 days","used":used,"resetsAt":end});
        seed(&h, at, json!([w]), json!({"7 days":points}), rows.clone());
        let got = kept(&h).await;
        assert_eq!(got["routed"]["tokens"], 300000, "{got}");
        if used == 100 {
            assert_eq!(got["holds"]["outside"], 70.0, "{got}");
            assert_eq!(got["holds"]["low"], true);
            assert_eq!(got["holds"]["tokens"], 1_000_000);
        } else {
            assert_eq!(got["holdsWhy"], "outside");
            assert!(got.get("holds").is_none());
        }
    }
}
