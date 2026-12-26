use super::*;

fn seed(db: &SqliteLedger, stamp: &str, i: usize) {
    let r = Record {
        time: stamp.into(),
        model: ["x", "x", "y"][i % 3].into(),
        provider: ["a", "b"][i % 2].into(),
        agent: ["cli", "app"][i % 2].into(),
        provider_account: ["one", "two"][i % 2].into(),
        provider_key_id: "slot".into(),
        caller_key_id: ["k", "l"][i % 2].into(),
        session: if i == 6 {
            String::new()
        } else {
            format!("s{i}")
        },
        input: i as i64 + 1,
        output: 2,
        status: 200,
        cost: Some(0.25),
        ..Default::default()
    };
    db.try_append(r.recorded().unwrap()).unwrap();
}
fn fixture(db: &SqliteLedger) {
    for (i, t) in [
        "2026-11-01T01:30:00-04:00",
        "2026-11-01T01:30:00-05:00",
        "2026-03-08T01:30:00-05:00",
        "2026-03-08T03:30:00-04:00",
        "2026-10-31T10:00:00+08:00",
        "2026-10-31T09:00:00Z",
        "2026-11-01T07:00:00Z",
    ]
    .iter()
    .enumerate()
    {
        seed(db, t, i)
    }
    db.flush().unwrap();
}
pub(super) fn local<'a>(db: &'a SqliteLedger, zone: &'a TimeZone) -> Data<'a> {
    Data {
        time: Time {
            now: "2026-11-01T07:30:00Z".parse().unwrap(),
            zone,
        },
        ..source(db)
    }
}
pub(super) async fn query(d: &Data<'_>, params: &str) -> Value {
    body(
        requests(call(&request(&format!("/?{params}")), None), d),
        200,
    )
    .await
}
#[tokio::test]
async fn future_preset() {
    let h = TestSandbox::new();
    let db = SqliteLedger::open(h.home()).unwrap();
    seed(&db, "2026-06-16T00:10:00Z", 0);
    db.flush().unwrap();
    let mut data = source(&db);
    data.time.now = "2026-06-15T23:55:00Z".parse().unwrap();
    let all = body(summary(call(&request("/?period=all"), None), &data), 200).await;
    assert!(all["since"].is_string());
    assert_eq!(all["series"][0]["calls"], 1);
    for period in ["today", "7d", "30d", "last:2h", "last:60h"] {
        let v = query(&data, &format!("period={period}")).await;
        assert_eq!(v["total"], 0);
        assert_eq!(v["calls"], 0);
    }
}
#[tokio::test]
async fn calendar_and_facets() {
    let h = TestSandbox::new();
    let db = SqliteLedger::open(h.home()).unwrap();
    fixture(&db);
    let zone = TimeZone::get("America/New_York").unwrap();
    let d = local(&db, &zone);
    let v = query(&d, "period=all&provider=a&model=x&day=2026-11-01").await;
    assert_eq!(v["by"]["provider"].as_array().unwrap().len(), 2);
    assert_eq!(v["by"]["modelAt"].as_array().unwrap().len(), 2);
    assert_eq!(v["chartBy"]["modelAt"].as_array().unwrap().len(), 4);
    for k in ["agents", "providers", "accounts", "callerKeys"] {
        assert_eq!(v[k].as_array().unwrap().len(), 2, "{k}")
    }
    // With day cleared, a/x still starts on October 30 in New York.
    assert_eq!(v["bucket"], "day");
    assert_eq!(v["series"][0]["label"], "Oct 30");
    let v = query(&d, "period=all").await;
    assert_eq!(v["bucket"], "week");
    assert_eq!(v["series"][0]["label"], "Mar 2");
    let v = query(&d, "period=today").await;
    assert_eq!(v["series"].as_array().unwrap().len(), 25);
    for (i, z) in [(1, "-04:00"), (2, "-05:00")] {
        let p = &v["series"][i];
        assert_eq!(p["label"], "01");
        assert_eq!(p["calls"], 1);
        assert_eq!(p["time"], format!("2026-11-01T01:00:00{z}"));
    }
    let v = query(&d, "period=2026-03-08..2026-03-08").await;
    assert_eq!(v["series"].as_array().unwrap().len(), 23);
    assert_eq!(v["series"][2]["label"], "03");
    let v = query(&d, "period=last:2h").await;
    assert_eq!(v["series"].as_array().unwrap().len(), 3);
    assert_eq!(v["series"][1]["by"]["provider"]["b"]["tokens"], 4);
    let v = query(&d, "period=2026-02-28..2026-05-07").await;
    assert_eq!(v["bucket"], "week");
    assert_eq!(v["series"][0]["label"], "Feb 23");
}
#[tokio::test]
async fn group_order_and_row_paging() {
    let h = TestSandbox::new();
    let db = SqliteLedger::open(h.home()).unwrap();
    fixture(&db);
    let zone = TimeZone::get("America/New_York").unwrap();
    let d = local(&db, &zone);
    for (key, ids) in [
        ("session", vec!["s1", "s0", "s5", "s4", "s3", "s2", "none"]),
        ("agent", vec!["cli", "app"]),
        ("model", vec!["x", "y"]),
    ] {
        let v = query(&d, &format!("period=all&group={key}&limit=1&offset=1")).await;
        assert_eq!(v["groupCount"], ids.len());
        assert_eq!(v["rows"][0]["session"], "s1");
        assert_eq!(
            v["groups"]
                .as_array()
                .unwrap()
                .iter()
                .map(|g| g["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ids
        );
    }
    for i in 7..521 {
        seed(&db, "2026-10-31T10:00:00+08:00", i)
    }
    db.flush().unwrap();
    let v = query(&d, "period=all&group=session&limit=1&offset=520").await;
    assert_eq!(v["total"], 521);
    assert_eq!(v["groupCount"], 521);
    assert_eq!(v["groups"].as_array().unwrap().len(), 200);
    assert_eq!(v["groups"][199]["id"], "none");
    assert_eq!(v["rows"][0]["session"], "s2");
}
#[test]
fn backdated_write_waits_for_next_read() {
    let h = TestSandbox::new();
    let db = SqliteLedger::open(h.home()).unwrap();
    for i in 0..501 {
        seed(&db, "2026-06-15T10:00:00Z", i);
    }
    db.flush().unwrap();
    let mut count = 0;
    db.visit_requests(&Default::default(), |_, row| {
        count += 1;
        if count == 500 {
            seed(&db, "2026-06-15T09:00:00Z", 501);
            db.flush()?;
        }
        assert_ne!(row.record.session, "s501");
        Ok(())
    })
    .unwrap();
    assert_eq!(count, 501);
    let mut seen = 0;
    db.visit_requests(&Default::default(), |_, row| {
        seen += usize::from(row.record.session == "s501");
        Ok(())
    })
    .unwrap();
    assert_eq!(seen, 1);
}
#[tokio::test]
async fn summary_preserves_dimensions() {
    let h = TestSandbox::new();
    let db = SqliteLedger::open(h.home()).unwrap();
    fixture(&db);
    let d = source(&db);
    let v = body(summary(call(&request("/?period=all"), None), &d), 200).await;
    assert_eq!(v["sessionCount"], 6);
    assert_eq!(v["sessions"][0]["id"], "s5");
    assert_eq!(v["sessions"][0]["agent"], "app");
    assert_eq!(v["providerKeys"][0]["id"], "a#slot");
    assert_eq!(v["providerKeys"][0]["calls"], 4);
    assert_eq!(v["models"].as_array().unwrap().len(), 4);
    assert_eq!(v["models"][0]["id"], "a/x");
    assert_eq!(v["models"][0]["billing"], "sub");
    assert_eq!(v["models"][0]["provider"], "a");
    assert_eq!(v["accounts"][0]["id"], "a@one");
    assert_eq!(v["accounts"][0]["calls"], 4);
    assert_eq!(v["accounts"][0]["cost"], 1.0);
    assert_eq!(v["billing"]["sub_calls"], 7);
    assert_eq!(v["billing"]["sub_value"], 1.75);
}
#[tokio::test]
async fn summary_uses_current_destinations_and_billing() {
    let h = TestSandbox::new();
    let db = SqliteLedger::open(h.home()).unwrap();
    for (agent, model, host, cache) in [
        ("a", "auto", "current", 0),
        ("b", "auto", "", 0),
        ("b", "tiny", "current", 400),
    ] {
        let row = Record {
            provider: "p".into(),
            model: model.into(),
            served: "tiny".into(),
            host: host.into(),
            session: "same".into(),
            agent: agent.into(),
            input: 1,
            cache_read: cache,
            cost: Some(0.5),
            status: 200,
            ..Record::start(now(), &TimeZone::UTC)
        };
        db.try_append(row.recorded().unwrap()).unwrap();
    }
    db.flush().unwrap();
    let config = Provider {
        id: "p",
        place: "other as current",
        free: true,
        keyed: true,
        ..Default::default()
    };
    let v = body(
        summary_with_providers(
            call(&request("/?period=all"), None),
            &source(&db),
            &[config],
        ),
        200,
    )
    .await;
    assert_eq!(v["models"][0]["id"], "p/auto → tiny");
    assert_eq!(v["models"][0]["calls"], 2);
    assert_eq!(v["models"][0]["asked"], "auto");
    assert_eq!(v["providerKeys"][0]["id"], "p#");
    assert_eq!(v["billing"]["actual_cost"], 0.0);
    assert_eq!(v["billing"]["actual_calls"], 3);
    assert_eq!(v["sessionCount"], 2);
    assert_eq!(v["sessions"][0]["agent"], "b");
}
#[tokio::test]
async fn mismatch_and_billing() {
    let h = TestSandbox::new();
    let db = SqliteLedger::open(h.home()).unwrap();
    for (p, host, rejected, cost) in [
        ("p", "api as one", false, 0.25),
        ("p", "api as two", false, 0.25),
        ("p", "api as three", true, 0.25),
        ("session-unknown", "", false, 0.0),
    ] {
        let r = Record {
            provider: p.into(),
            host: host.into(),
            session: host.into(),
            model: "tiny".into(),
            served: "large".into(),
            input: 1,
            cost: Some(cost),
            status: 200,
            rejected,
            ..Record::start(now(), &TimeZone::UTC)
        };
        db.try_append(r.recorded().unwrap()).unwrap();
    }
    db.flush().unwrap();
    let d = source(&db);
    let v = query(&d, "group=session&mismatch=1&period=all").await;
    assert_eq!(v["groupCount"], 3, "{v}");
    assert!(
        v["groups"]
            .as_array()
            .unwrap()
            .iter()
            .all(|g| g["swaps"] == 1)
    );
    let v = body(
        summary_with_providers(
            call(&request("/?period=all"), None),
            &d,
            &[Provider {
                id: "p",
                subscription: true,
                place: "one",
                ..Default::default()
            }],
        ),
        200,
    )
    .await;
    assert_eq!(v["billing"]["sub_value"], 0.5);
    assert_eq!(v["billing"]["direct_calls"], 1);
    assert!(v["billing"].get("direct_value").is_none());
    for host in ["one", "two"] {
        assert!(
            v["models"]
                .as_array()
                .unwrap()
                .iter()
                .any(|g| g["host"] == host
                    && g["sub"] == format!("p · {host}")
                    && g["billing"] == "sub")
        );
    }
}
#[tokio::test]
async fn rolling_cross_midnight() {
    let h = TestSandbox::new();
    let db = SqliteLedger::open(h.home()).unwrap();
    seed(&db, "2026-06-15T01:10:00Z", 0);
    db.flush().unwrap();
    let mut d = source(&db);
    d.time.now = "2026-06-15T02:00:00Z".parse().unwrap();
    let v = query(&d, "period=last:60h").await;
    assert_eq!(v["calls"], 1);
    assert_eq!(v["series"].as_array().unwrap().last().unwrap()["calls"], 1);
}
