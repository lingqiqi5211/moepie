#[path = "../../plugin-host/download.rs"]
mod download;
#[path = "../../plugin-host/lifecycle.rs"]
mod lifecycle;
#[path = "../../plugin-host/storage.rs"]
mod storage;

use moepie_core::plugins::{FromHost, ToHost};
use serde_json::Value;

#[test]
fn both_directions_round_trip_the_bun_examples() {
    let lines = include_str!("../../plugin-host/wire.ndjson").lines();
    assert_eq!(lines.clone().count(), 20);
    for line in lines {
        let mut frame: Value = serde_json::from_str(line).unwrap();
        // Bun writes the clear sentinel as -1. Rust serializes every reading as f64.
        if frame["type"] == "load" {
            assert_eq!(frame["loads"]["large"], -1);
            frame["loads"]["large"] = Value::from(-1.0);
        }
        let encoded = if frame.get("method").is_some() {
            let request: ToHost = serde_json::from_str(line).unwrap();
            serde_json::to_value(request).unwrap()
        } else {
            let reply: FromHost = serde_json::from_str(line).unwrap();
            serde_json::to_value(reply).unwrap()
        };
        assert_eq!(encoded, frame);
    }
}

#[test]
fn rejects_incompatible_or_ambiguous_frames() {
    for line in [
        r#"{"v":"2","id":1,"method":"shutdown"}"#,
        r#"{"v":"1","id":0,"method":"abort"}"#,
        r#"{"v":"1","id":4294967296,"method":"abort"}"#,
        r#"{"v":"1","id":1,"method":"unknown"}"#,
    ] {
        assert!(serde_json::from_str::<ToHost>(line).is_err(), "{line}");
    }
    for line in [
        r#"{"id":1,"type":"stopped"}"#,
        r#"{"v":"1","id":1,"type":"error","code":"unknown"}"#,
        r#"{"v":"1","id":1,"type":"error","code":"load_failed","message":"raw exception"}"#,
        r#"{"v":"1","id":1,"type":"stopped","code":"cancelled"}"#,
    ] {
        assert!(serde_json::from_str::<FromHost>(line).is_err(), "{line}");
    }
}
