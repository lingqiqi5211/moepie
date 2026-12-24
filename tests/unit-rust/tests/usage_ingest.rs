use jiff::{Timestamp, tz::TimeZone};
use moepie_core::usage::{
    Filter, Ledger, MAX_REPORT_BYTES, MAX_REPORT_RECORDS, Page, Record, SqliteLedger,
    parse_reported,
};
use moepie_unit_tests::TestSandbox;
use serde_json::{Value, json};
use std::sync::{Arc, Barrier};

fn now() -> Timestamp {
    "2026-05-20T00:00:00Z".parse().unwrap()
}
fn record(id: &str) -> Value {
    json!({"rid":id,"agent":" demo ","provider":"p","model":"m","status":200,"t":"2026-05-19T00:10:00+04:00","in":10})
}
fn ingest(db: &SqliteLedger, data: Value) -> Value {
    let batch = parse_reported(&serde_json::to_vec(&data).unwrap(), now()).unwrap();
    serde_json::to_value(db.ingest_reported(batch).unwrap()).unwrap()
}

#[test]
fn report_validates_in_field_order_before_any_write() {
    let home = TestSandbox::new();
    let db = SqliteLedger::open(home.home()).unwrap();
    for (patch, field) in [
        (json!({"z":true,"a":true,"rid":null}), "a"),
        (json!({"callerKeyId":"not-allowed"}), "callerKeyId"),
        (json!({"source":"reported"}), "source"),
        (json!({"rid":null}), "rid"),
        (json!({"agent":"  "}), "agent"),
        (json!({"provider":12}), "provider"),
        (json!({"model":"你".repeat(257)}), "model"),
        (json!({"session":"a\nb"}), "session"),
        (json!({"t":"2026-05-20T01:00:00.000000001Z"}), "t"),
        (json!({"t":"1999-12-31T23:59:59Z"}), "t"),
        (json!({"t":"2026-05-19 00:10:00Z"}), "t"),
        (json!({"t":"2026-02-29T01:00:00Z"}), "t"),
        (json!({"in":100000001}), "in"),
        (json!({"out":"1"}), "out"),
        (json!({"cache_read":-1}), "cache_read"),
        (
            json!({"cache_write_1h":3,"cache_write":2}),
            "cache_write_1h",
        ),
        (json!({"reasoning":0.5}), "reasoning"),
        (json!({"ms":86400001}), "ms"),
        (json!({"ttft_ms":-1}), "ttft_ms"),
        (json!({"first_text_ms":300,"ttft_ms":301}), "first_text_ms"),
        (json!({"first_text_ms":1,"ms":0}), "first_text_ms"),
        (json!({"ms":1200,"flow_ms":1502}), "flow_ms"),
        (json!({"flow_ms":1e12}), "flow_ms"),
        (json!({"status":99}), "status"),
        (json!({"status":600}), "status"),
        (json!({"status":null}), "status"),
        (json!({"cost":-1}), "cost"),
        (json!({"cost":"5"}), "cost"),
        (json!({"cost":10000.1}), "cost"),
    ] {
        let mut bad = record("b");
        bad.as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        let body = json!([record("a"), bad]);
        let fault = parse_reported(&serde_json::to_vec(&body).unwrap(), now()).unwrap_err();
        assert_eq!((fault.index, fault.field.as_str()), (1, field), "{body}");
    }
    for (body, index, field) in [
        ("[]", -1, "body"),
        ("{}", 0, "rid"),
        ("[1]", 0, "record"),
        ("[null]", 0, "record"),
        ("[{}]x", -1, "body"),
        ("null", -1, "body"),
        ("{", 0, "record"),
    ] {
        let fault = parse_reported(body.as_bytes(), now()).unwrap_err();
        assert_eq!((fault.index, fault.field.as_str()), (index, field));
    }
    let oversized = vec![b' '; MAX_REPORT_BYTES + 1];
    assert!(
        parse_reported(&oversized, now())
            .unwrap_err()
            .message
            .contains("bytes")
    );
    assert_eq!(db.totals(&Filter::default()).unwrap().requests, 0);
}

#[test]
fn report_keeps_speed_cost_unicode_and_accepted_positions_after_replay() {
    let home = TestSandbox::new();
    let db = SqliteLedger::open(home.home()).unwrap();
    db.try_append(
        Record {
            request_id: "one".into(),
            ..Record::start(now(), &TimeZone::UTC)
        }
        .recorded()
        .unwrap(),
    )
    .unwrap();
    db.flush().unwrap();
    let mut first = record(" one ");
    first.as_object_mut().unwrap().extend(json!({"t":"2026-05-20T01:00:00.0000000001Z","ms":1200,"ttft_ms":300,"first_text_ms":400,"flow_ms":1501,"reasoning":10,"out":20,"cost":0,"cache_write_1h":2,"cache_write":2,"session":"你".repeat(256),"effort":null}).as_object().unwrap().clone());
    let mut second = record("two");
    second["err"] = json!("错".repeat(1500));
    second["t"] = json!("2000-01-01T00:00:00Z");
    second["cost"] = json!(10000);
    let body = json!([first, record("one"), second]);
    assert_eq!(
        ingest(&db, body.clone()),
        json!({"accepted":2,"skipped":1,"records":[{"index":0,"rid":"one","status":"accepted"},{"index":1,"rid":"one","status":"skipped"},{"index":2,"rid":"two","status":"accepted"}]})
    );
    db.flush().unwrap();
    drop(db);
    let db = SqliteLedger::open(home.home()).unwrap();
    assert_eq!(ingest(&db, body)["skipped"], 3);
    let f = Filter {
        source: Some("reported".into()),
        ..Default::default()
    };
    let rows = db.requests(&f, &Page::default()).unwrap().items;
    assert_eq!(rows.len(), 2);
    let r = &rows[0].record;
    assert_eq!(r.agent, "demo");
    assert!(r.caller_key_id.is_empty());
    assert_eq!(r.session.chars().count(), 256);
    assert_eq!(rows[0].charge.cost_usd, Some(0.));
    let speed = rows[0].decode.unwrap();
    assert_eq!((speed.tokens, speed.ms), (10, 800));
    assert_eq!(rows[1].record.error.len(), 4095);
    assert_eq!(db.totals(&f).unwrap().cost_usd, Some(10000.));
    db.clear_usage("", "", now()).unwrap();
    assert_eq!(ingest(&db, record("two"))["accepted"], 0);
    assert_eq!(
        std::fs::read_to_string(home.path("usage.jsonl"))
            .unwrap()
            .lines()
            .count(),
        3
    );
}

#[test]
fn report_backfills_five_thousand_on_their_original_days_and_rolls_back_on_error() {
    let home = TestSandbox::new();
    let db = SqliteLedger::open(home.home()).unwrap();
    let mut rows: Vec<_> = (0..MAX_REPORT_RECORDS)
        .map(|i| {
            let mut r = record(&i.to_string());
            r["t"] = json!(format!("2026-05-{:02}T12:00:00Z", 1 + i % 10));
            r
        })
        .collect();
    let raw = rusqlite::Connection::open(db.database_path()).unwrap();
    raw.execute_batch("CREATE TRIGGER stop BEFORE INSERT ON calls WHEN NEW.id=2 OR (SELECT max(id) FROM calls)=1 BEGIN SELECT RAISE(ABORT,'interrupted'); END").unwrap();
    let batch = parse_reported(&serde_json::to_vec(&rows[..2]).unwrap(), now()).unwrap();
    assert!(db.ingest_reported(batch).is_err());
    assert_eq!(db.totals(&Filter::default()).unwrap().requests, 0);
    raw.execute_batch("DROP TRIGGER stop").unwrap();
    let result = ingest(&db, json!(rows));
    assert_eq!(result["accepted"], 5000);
    assert_eq!(result["records"][4999]["rid"], "4999");
    let f = Filter::calendar(now(), 14, &TimeZone::UTC).unwrap();
    assert_eq!(db.totals(&f).unwrap().requests, 2000);
    rows.push(record("too-many"));
    assert_eq!(
        parse_reported(&serde_json::to_vec(&rows).unwrap(), now())
            .unwrap_err()
            .index,
        -1
    );
}

#[test]
fn simultaneous_posts_and_gateway_calls_keep_only_one_of_each_reported_id() {
    let home = TestSandbox::new();
    let db = Arc::new(SqliteLedger::open(home.home()).unwrap());
    let peer = Arc::new(SqliteLedger::open(home.home()).unwrap());
    let gate = Arc::new(Barrier::new(16));
    let mut handles = vec![];
    for i in 0..16 {
        let db = if i % 2 == 0 { db.clone() } else { peer.clone() };
        let gate = gate.clone();
        handles.push(std::thread::spawn(move || {
            let rows: Vec<_> = (0..40)
                .map(|j| record(&format!("{}-{j}", if j % 2 == 0 { 0 } else { i })))
                .collect();
            gate.wait();
            db.try_append(Record::start(now(), &TimeZone::UTC).recorded().unwrap())
                .unwrap();
            ingest(&db, json!(rows))["accepted"].as_i64().unwrap()
        }));
    }
    assert_eq!(
        handles.into_iter().map(|h| h.join().unwrap()).sum::<i64>(),
        340
    );
    db.flush().unwrap();
    peer.flush().unwrap();
    assert_eq!(db.totals(&Filter::default()).unwrap().requests, 356);
    assert_eq!(
        std::fs::read_to_string(home.path("usage.jsonl"))
            .unwrap()
            .lines()
            .count(),
        356
    );
}
