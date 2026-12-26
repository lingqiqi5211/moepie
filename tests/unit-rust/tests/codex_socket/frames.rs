use crate::codex::frames::{self, History};
use axum::http::HeaderMap;
use serde_json::{Value, json};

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
fn relay_fields() {
    for (value, expected) in [
        ("null", ""),
        (r#""""#, ""),
        (r#""r\u0031""#, "r1"),
        ("true", "true"),
        ("9007199254740993", "9007199254740993"),
        ("42.0", "42"),
        ("-1e3", "-1000"),
        ("1E3", "1000"),
        ("[1, 2]", "[1, 2]"),
        (r#"{"a": 1}"#, r#"{"a": 1}"#),
    ] {
        let frame = |kind: &str| {
            frames::Frame::parse(&format!(r#"{{"type":{kind},"response":{{"id":{value}}}}}"#))
                .unwrap()
        };
        let ordinary = frame(value);
        assert_eq!(ordinary.kind, expected);
        assert_eq!(ordinary.id(), None);
        let done = frame(r#""response.completed""#);
        assert_eq!(
            done.id().as_deref(),
            (!expected.is_empty()).then_some(expected)
        );
    }
}

#[test]
fn json_boundaries() {
    let original = History::parse(r#"{"input":[]}"#).unwrap();
    for body in ["", "{}", "中", "中{}", "[{}]", " {broken"] {
        assert!(original.delta("r", body, &original, false).is_none());
        assert!(frames::message(body.as_bytes(), &HeaderMap::new()).is_none());
    }
    for prefix in [" ", "\n  ", "\t\r\n"] {
        let body = format!("{prefix}{{\"input\":[]}} ");
        let delta = original.delta("r", &body, &original, false).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&delta).unwrap(),
            json!({"input":[],"previous_response_id":"r"})
        );
    }
}

#[test]
fn create_boundaries() {
    for bad in ["", "中", "中{}", " [1]", "{broken}"] {
        assert_eq!(frames::create(bad), None);
    }
    for body in ["{}", "  {}", " { } ", "\n {\"input\":[]}"] {
        let mut expected: Value = serde_json::from_str(body).unwrap();
        expected["type"] = json!("response.create");
        let raw = frames::create(body).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&raw).unwrap(), expected);
    }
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
