#[path = "codex_socket/wire.rs"]
mod wire;
use axum::http::HeaderMap;
use moepie_core::clock::Timestamp;
use moepie_gateway::codex::{
    frames::{self, History},
    limits,
};
use moepie_unit_tests::ManualClock;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

#[test]
fn eligibility() {
    let mut h = HeaderMap::new();
    for raw in [
        "invalid",
        "[]",
        r#"{"stream":false}"#,
        r#"{"type":null,"stream":true}"#,
        r#"{"stream":"false"}"#,
        r#"{"stream":0}"#,
        r#"{"stream":[]}"#,
        "{}",
    ] {
        assert_eq!(frames::message(raw.as_bytes(), &h), None);
    }
    for enabled in ["true", "1", r#""True""#] {
        let body = format!("{{\"stream\":{enabled}, \"n\":9007199254740993}}");
        assert_eq!(frames::message(body.as_bytes(), &h).unwrap(), body);
    }
    h.insert("x-codex-turn-state", "from-header".parse().unwrap());
    let body = frames::message(br#"{"stream":true,"client_metadata":null}"#, &h).unwrap();
    assert_eq!(
        body,
        r#"{"stream":true,"client_metadata":{"x-codex-turn-state":"from-header"}}"#
    );
    assert!(frames::message(br#"{"stream":true,"client_metadata":1}"#, &h).is_none());
    h.insert(
        "x-openai-internal-codex-responses-lite",
        "TRUE".parse().unwrap(),
    );
    let body=frames::message(br#"{"stream":true,"client_metadata":{"x-codex-turn-state":"existing","n":9007199254740993}}"#,&h).unwrap();
    assert!(body.contains(r#""x-codex-turn-state":"existing""#));
    assert!(body.contains("9007199254740993"));
    assert!(body.contains(r#""ws_request_header_x_openai_internal_codex_responses_lite":"true""#));
    assert_eq!(
        frames::sse("", "{\r\n \"a\" : \"x \\\" y\" }"),
        b"data: {\"a\":\"x \\\" y\"}\n\n"
    );
    assert_eq!(frames::sse("e", "{  }"), b"event: e\ndata: {  }\n\n");
    assert_eq!(frames::sse("x\ndata: fake", "{}"), b"data: {}\n\n");
}

#[test]
fn history() {
    let mut first = History::parse(
        r#"{"model":"a", "input":[{"a":[{"id":2,"x":3}],"id":"one","status":"ok"}],"store":false}"#,
    )
    .unwrap();
    assert_eq!(first.record(r#"{"item":2}"#), None);
    first
        .record(r#"{"item":{"type":"reasoning","text":"original"}}"#)
        .unwrap();
    first.record(r#"{"item":{"text":"reply"}}"#).unwrap();
    let raw = r#"{"store":false,"input":[{"a":[{"x":3,"logprobs":[5],"id":2,"z":null,"b":[],"annotations":4}]},{"text":"reply"},{"n":9007199254740993}],"model":"a","stream_options":{},"client_metadata":1}"#;
    let delta = |body: &str, tr| first.delta("last", body, &History::parse(body).unwrap(), tr);
    assert_eq!(delta(raw, false), None);
    assert_eq!(
        delta(raw, true).unwrap(),
        r#"{"previous_response_id":"last","store":false,"input":[{"n":9007199254740993}],"model":"a","stream_options":{},"client_metadata":1}"#
    );
    let native = raw.replace(
        r#"{"text":"reply"}"#,
        r#"{"type":"reasoning","text":"original"},{"text":"reply"}"#,
    );
    assert_eq!(delta(&native, false), delta(raw, true));
    assert_eq!(
        first.delta("", raw, &History::parse(raw).unwrap(), true),
        None
    );
    for changed in [
        native.replace("original", "different"),
        raw.replace("reply", "changed"),
        raw.replace("\"id\":2", "\"id\":4"),
        raw.replace("false", "true"),
        raw.replace(r#""model":"a""#, r#""model":"b""#),
        raw.replace("3,\"logprobs", "4,\"logprobs"),
        r#"{"model":"a","input":[],"store":false}"#.into(),
    ] {
        assert_eq!(delta(&changed, true), None, "{changed}");
    }
    for raw in [
        r#"{"input":[1]}"#,
        r#"{"input":[],"previous_response_id":null}"#,
        r#"{"input":"str"}"#,
    ] {
        assert!(History::parse(raw).is_none());
    }
}

const EVENT: &str = r#"{"type":"codex.rate_limits","rate_limits":{"primary":{"used_percent":97.5,"window_minutes":300,"reset_at":1800003600,"reset_after_seconds":12},"secondary":{"used_percent":0,"window_minutes":10080,"reset_after_seconds":10}}}"#;

#[test]
fn quota_header_precedence_and_invalid_values() {
    let mut h = HeaderMap::new();
    h.insert("x-codex-plan-type", "existing".parse().unwrap());
    let mut v: Value = serde_json::from_str(EVENT).unwrap();
    v["plan_type"] = json!("new");
    v["credits"] = json!({"balance":42});
    v["metered_limit_name"] = json!("");
    v["limit_name"] = json!("Fallback_Meter");
    limits::fill(&mut h, &v);
    assert_eq!(h["x-codex-plan-type"], "existing");
    assert_eq!(h["x-codex-credits-balance"], "42");
    assert_eq!(h["x-fallback-meter-primary-used-percent"], "97.5");
    h.insert("x-codex-primary-used-percent", "NaN".parse().unwrap());
    h.insert("x-codex-primary-window-minutes", "300".parse().unwrap());
    let now = Timestamp::from_second(100).unwrap();
    assert!(limits::headers(&h, now).is_empty());
    v["type"] = json!("other");
    assert!(limits::event(v.to_string().as_bytes(), now).is_empty());
    v["type"] = json!("codex.rate_limits");
    v["rate_limits"]["primary"]["reset_at"] = json!(0);
    v["rate_limits"]["secondary"]["reset_after_seconds"] = json!(-1);
    let windows = limits::event(v.to_string().as_bytes(), now);
    assert_eq!(windows[0].resets.unwrap().as_second(), 112);
    assert_eq!(windows[1].resets, None);
}

#[tokio::test]
async fn limits_heard() {
    let now = Timestamp::from_second(100).unwrap();
    let body = format!(
        "event: msg\ndata: {{\"type\":\"response.created\"}}\n\ndata: {EVENT}\r\n\r\ndata: {EVENT}\n\n"
    );
    let mut h = HeaderMap::new();
    let mut v: Value = serde_json::from_str(EVENT).unwrap();
    limits::fill(&mut h, &v);
    for ls in [
        limits::event(EVENT.as_bytes(), now),
        limits::headers(&h, now),
    ] {
        assert_eq!(ls.len(), 2);
        assert_eq!(
            (
                ls[0].used,
                ls[0].span.as_secs(),
                ls[0].resets.unwrap().as_second()
            ),
            (97.5, 18000, 1800003600)
        );
        assert_eq!(
            (
                ls[1].used,
                ls[1].span.as_secs(),
                ls[1].resets.unwrap().as_second()
            ),
            (0., 604800, 110)
        );
    }
    for n in [1, 2, 7, body.len()] {
        let mut tap = limits::Tap::default();
        let values: Vec<_> = body
            .as_bytes()
            .chunks(n)
            .flat_map(|c| tap.read(c, now))
            .map(|l| l.used)
            .collect();
        assert_eq!(values, [97.5, 0.]);
    }
    v["metered_limit_name"] = json!("other_meter");
    limits::fill(&mut h, &v);
    assert_eq!(h["x-other-meter-primary-used-percent"], "97.5");
    assert!(limits::event(v.to_string().as_bytes(), now).is_empty());
    v["metered_limit_name"] = json!(" Codex ");
    v["rate_limits"]["primary"]["window_minutes"] = json!(0);
    assert_eq!(limits::event(v.to_string().as_bytes(), now).len(), 1);
    let mut tap = limits::Tap::default();
    tap.read(&vec![b'x'; 65537], now);
    assert!(tap.read(body.as_bytes(), now).is_empty());
    for status in [200u16, 429] {
        let mut reply = axum::http::Response::new(reqwest::Body::from(body.clone()));
        *reply.status_mut() = status.try_into().unwrap();
        *reply.headers_mut() = h.clone();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = seen.clone();
        let reply = limits::observe(
            reply.into(),
            Arc::new(ManualClock::at("2026-01-01T00:00:00Z")),
            move |ls| sink.lock().unwrap().push(ls[0].used),
        );
        assert_eq!(*seen.lock().unwrap(), [97.5]);
        assert_eq!(reply.status(), status);
        assert_eq!(reply.bytes().await.unwrap(), body);
        assert_eq!(
            seen.lock().unwrap().len(),
            if status == 200 { 2 } else { 1 }
        );
    }
}
