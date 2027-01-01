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
const SESSION_FIRST: &str = "2026-09-10T10:00:00.123456Z";
const SESSION_LAST: &str = "2026-09-30T11:30:00.987654Z";
const SWITCHED: &str = "2026-09-20T11:00:00Z";
const REJECTED: &str = "2026-09-20T11:01:00Z";
const SECOND_SESSION: &str = "2026-09-15T12:00:00Z";
const NO_SESSION: &str = "2026-09-18T12:00:00Z";

#[tokio::test]
async fn session_groups_survive_ungrouped_reads_and_sqlite_reopen() {
    let h = TestSandbox::new();
    let db = SqliteLedger::open(h.home()).unwrap();
    for (time, session, input, output, cache_read, served, status) in [
        (SESSION_FIRST, "s1", 100, 20, 50, "", 200),
        (SWITCHED, "s1", 200, 40, 0, "gpt-6-mini", 200),
        (REJECTED, "s1", 900, 90, 0, "", 429),
        (SECOND_SESSION, "s2", 300, 60, 0, "", 200),
        (NO_SESSION, "", 50, 10, 0, "", 200),
        (SESSION_LAST, "s1", 400, 80, 0, "", 200),
    ] {
        let (agent, provider, model) = if session == "s2" {
            ("claude-code", "anthropic", "claude-sonnet-5")
        } else {
            ("codex", "relay", "gpt-6")
        };
        let row = Record {
            time: time.into(),
            session: session.into(),
            agent: agent.into(),
            provider: provider.into(),
            model: model.into(),
            served: served.into(),
            input,
            output,
            cache_read,
            status,
            rejected: status == 429,
            cost: Some(0.25),
            ..Default::default()
        };
        db.try_append(row.recorded().unwrap()).unwrap();
    }
    db.flush().unwrap();
    check_session_groups(&db, "2026-09-30T12:00:00Z").await;
    db.close().unwrap();

    let reopened = SqliteLedger::open(h.home()).unwrap();
    check_session_groups(&reopened, "2026-10-01T12:00:00Z").await;
    reopened.close().unwrap();
}

async fn check_session_groups(db: &SqliteLedger, now: &str) {
    let mut data = source(db);
    data.time.now = now.parse().unwrap();
    let plain = query(&data, "period=all").await;
    assert!(plain.get("groups").is_none());
    assert_eq!(plain["total"], 6);
    assert_eq!(plain["calls"], 5);
    assert_eq!(plain["input"], 1050);
    assert_eq!(plain["output"], 210);
    assert_eq!(plain["cache_read"], 50);
    assert_eq!(plain["cost"], 1.25);
    assert_eq!(plain["swaps"], 1);

    let grouped = query(&data, "period=all&group=session&offset=1&limit=2").await;
    for field in [
        "total",
        "calls",
        "input",
        "output",
        "cache_read",
        "cost",
        "swaps",
    ] {
        assert_eq!(grouped[field], plain[field], "{field}");
    }
    assert_eq!(grouped["offset"], 1);
    let rows = grouped["rows"].as_array().unwrap();
    assert_eq!(rows.as_slice(), &plain["rows"].as_array().unwrap()[1..3]);
    assert_eq!(rows[0]["t"], REJECTED);
    assert_eq!(rows[0]["status"], 429);
    assert_eq!(rows[1]["t"], SWITCHED);
    assert_eq!(rows[1]["swapped"], true);

    assert_eq!(grouped["groupCount"], 3);
    let groups = grouped["groups"].as_array().unwrap();
    assert_eq!(groups.len(), 3);
    for (g, (id, first, last, rows, calls, input, output, cache_read, cost)) in groups.iter().zip([
        (
            "s1",
            "2026-09-10T10:00:00.123Z",
            "2026-09-30T11:30:00.987Z",
            4,
            3,
            700,
            140,
            50,
            0.75,
        ),
        ("s2", SECOND_SESSION, SECOND_SESSION, 1, 1, 300, 60, 0, 0.25),
        ("none", NO_SESSION, NO_SESSION, 1, 1, 50, 10, 0, 0.25),
    ]) {
        for (field, expected) in [
            ("id", json!(id)),
            ("first", json!(first)),
            ("last", json!(last)),
            ("rows", json!(rows)),
            ("calls", json!(calls)),
            ("input", json!(input)),
            ("output", json!(output)),
            ("cache_read", json!(cache_read)),
            ("cost", json!(cost)),
        ] {
            assert_eq!(g[field], expected, "{id} {field}");
        }
    }

    let swapped = query(&data, "period=all&group=session&mismatch=1").await;
    assert_eq!(swapped["total"], 1);
    assert_eq!(swapped["calls"], 1);
    assert_eq!(swapped["input"], 200);
    assert_eq!(swapped["output"], 40);
    assert_eq!(swapped["cost"], 0.25);
    assert_eq!(swapped["swaps"], 1);
    assert_eq!(swapped["rows"], json!([rows[1]]));
    assert_eq!(swapped["groupCount"], 1);
    let mut expected_group = groups[0].clone();
    expected_group["rows"] = json!(1);
    assert_eq!(swapped["groups"], json!([expected_group]));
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
