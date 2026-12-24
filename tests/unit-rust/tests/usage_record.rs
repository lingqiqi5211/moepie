use std::time::Duration;

use jiff::tz::TimeZone;
use moepie_core::usage::{Decode, Ledger, Record, SqliteLedger, Totals};
use moepie_unit_tests::TestSandbox;
use serde_json::json;

#[test]
fn legacy_required_fields_and_distinct_zero_values() {
    let at = "2026-12-01T00:00:00.01234Z".parse().unwrap();
    let mut r = Record::start(at, &TimeZone::UTC);
    r.app = "local".into();
    r.account_id = "account-1".into();
    let mut expected = json!({"t":"2026-12-01T00:00:00.01234Z","agent":"","provider":"","model":"",
        "in":0,"out":0,"cache_read":0,"cache_write":0,"ms":0,"status":0});
    assert_eq!(serde_json::to_value(&r).unwrap(), expected);
    r.compaction = Some(false);
    r.cost = Some(0.0);
    r.credits = Some(0.0);
    r.up_parts = Some(Default::default());
    expected["compaction"] = false.into();
    expected["cost"] = 0.0.into();
    expected["credits"] = 0.0.into();
    expected["up_parts"] = json!({});
    assert_eq!(serde_json::to_value(&r).unwrap(), expected);
    r.cost = Some(f64::NAN);
    assert!(r.recorded().is_err());
    assert!(Record::default().recorded().is_err());
}

#[test]
fn record_keeps_every_legacy_field_without_body_or_management_ids() {
    let input: serde_json::Value = serde_json::from_str(r#"{
        "operation":"generate_content", "route_id":123, "t":"2026-09-20T23:00:00.123456789-04:00",
        "agent":"a", "provider":"p", "host":"loopback", "providerKeyId":"up-id", "providerKeyName":"up",
        "providerAccount":"acct", "callerKeyId":"caller-id", "callerKeyName":"caller", "callerIssuerId":"issuer",
        "session_provider":"other", "session_account":"creator", "session_official_login":true,
        "model":"m", "req":"alias", "served":"m2", "upstream":"vendor", "in":123, "out":1300,
        "cache_read":90, "cache_write":14, "cache_write_1h":6, "cache_unknown":true, "reasoning":1100,
        "effort":"high", "tier_asked":"fast", "tier_sent":"priority", "tier_served":"default",
        "ms":3400, "ttft_ms":400, "first_text_ms":1400, "compaction":true, "first_reasoning_ms":405,
        "reasoning_hidden":true, "sent_ms":45, "own_ms":30, "masking_ms":10, "retried_ms":7,
        "queued_ms":6, "flow_ms":1500, "status":503, "err":"try again\nsoon", "err_type":"busy",
        "rid":"r", "response_id":"response", "ep":"/v1/messages", "stop":"end_turn",
        "session":"s", "native_session":"n", "subagent":"child", "parent_agent":"parent",
        "rejected":true, "tries":265, "handed_on":true, "up_bytes":8800000000, "plain_bytes":42,
        "down_bytes":53, "image_files_saved":-518, "image_files":2,
        "up_parts":{"system":1024,"tools":2048,"images":3072}, "ws":true, "kind":"vision",
        "via":"hop", "archive":"day/id", "computer":"other", "source":"reported", "cost":0.03125,"credits":2.5
    }"#).unwrap();
    let mut extended = input.clone();
    extended["body_in"] = "secret".into();
    extended["account_id"] = "ignored".into();
    let record: Record = serde_json::from_value(extended).unwrap();
    assert_eq!(record.account_id, "");
    let home = TestSandbox::new();
    let db = SqliteLedger::open(home.home()).unwrap();
    db.try_append(record.clone().recorded().unwrap()).unwrap();
    db.flush().unwrap();
    assert_eq!(db.request(1).unwrap().unwrap().record, record);
    let file = std::fs::read_to_string(home.path("usage.jsonl")).unwrap();
    assert!(file.ends_with('\n'));
    assert_eq!(file.lines().count(), 1);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&file).unwrap(),
        input
    );
}

#[test]
fn wide_legacy_counts_and_original_zone_survive_reopening() {
    let home = TestSandbox::new();
    let r = Record {
        time: "2026-10-21T12:00:00.000000123+05:30".into(),
        input: 3_000_000_000,
        output: 3_100_000_000,
        ms: 2_592_000_000,
        queued_ms: -2_592_000_000,
        tries: 100_000,
        image_files: 100_000,
        up_bytes: 5_000_000_000,
        image_files_saved: -40,
        ..Record::default()
    };
    let db = SqliteLedger::open(home.home()).unwrap();
    db.try_append(r.clone().recorded().unwrap()).unwrap();
    db.flush().unwrap();
    drop(db);
    let db = SqliteLedger::open(home.home()).unwrap();
    assert_eq!(db.request(1).unwrap().unwrap().record, r);
    let t = db.totals(&Default::default()).unwrap();
    assert_eq!(
        (t.input, t.output, t.up_bytes, t.image_files_saved),
        (r.input, r.output, r.up_bytes, -40)
    );
    let line = std::fs::read(home.path("usage.jsonl")).unwrap();
    assert_eq!(serde_json::from_slice::<Record>(&line).unwrap(), r);
}

fn timed() -> Record {
    let at = "2026-09-23T12:00:00Z".parse().unwrap();
    Record {
        output: 1_000,
        ttft_ms: 1000,
        ..Record::start(at, &TimeZone::get("Asia/Shanghai").unwrap())
    }
}

#[test]
fn finish_freezes_elapsed_and_excludes_bursts() {
    for (output, ms, ttft_ms, flow_ms, want) in [
        (8264, 24360, 24359, 0, None),
        (1000, 1099, 1000, 0, None),
        (1001, 1100, 1000, 0, None),
        (1000, 1100, 1000, 25, Some(100)),
        (100, 3000, 1000, 499, None),
        (100, 3000, 1000, 500, Some(2000)),
        (0, 3000, 1000, 0, None),
        (100, 3000, 0, 0, None),
        (100, 3000, 1000, 0, Some(2000)),
    ] {
        let call = Record {
            output,
            ttft_ms,
            flow_ms,
            ..timed()
        }
        .finish(Duration::from_millis(ms))
        .unwrap();
        assert_eq!(call.record().time, "2026-09-23T20:00:00+08:00");
        assert_eq!(call.record().ms, ms as i64);
        assert_eq!(call.decode(), want.map(|ms| Decode { tokens: output, ms }));
    }
    assert_eq!(Totals::default().speed(), 0.0);
    assert_eq!(Totals::default().mean_ttft_ms(), 0);
}

#[test]
fn reasoning_speed_requires_a_visible_answer_or_paced_reasoning() {
    for (reasoning, first_text_ms, first_reasoning_ms, reasoning_hidden, flow_ms, want) in [
        (800, 14_000, 0, true, 0, Some((200, 1500))),
        (1100, 14_000, 0, false, 0, None),
        (1, 14_000, 0, false, 0, None),
        (800, 0, 0, false, 0, None),
        (800, 0, 999, false, 14_000, None),
        (800, 0, 1500, false, 0, None),
        (800, 0, 1500, false, 14_000, Some((1000, 14_000))),
        (800, 0, 1500, true, 14_000, None),
        (0, 0, 0, true, 0, None),
        (0, 14_000, 0, false, 0, Some((1000, 14_500))),
    ] {
        let r = Record {
            reasoning,
            first_text_ms,
            first_reasoning_ms,
            reasoning_hidden,
            flow_ms,
            ..timed()
        };
        assert_eq!(
            r.finish(Duration::from_millis(15_500)).unwrap().decode(),
            want.map(|(tokens, ms)| Decode { tokens, ms })
        );
    }
}
