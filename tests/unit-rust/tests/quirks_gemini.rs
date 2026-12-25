use moepie_protocol::{Protocol, chat::Reply, quirks::Rules, reply::Error};
use serde_json::{Value, json};

#[test]
fn native_google_json_schema_keeps_boolean_properties_and_annotations() {
    let body = br#"{ "tools":[{"functionDeclarations":[{"name":"ask","parametersJsonSchema":{"properties":{"free":true,"deny":false,"t":{"x-extra":42}}}}]}]}"#;
    let rules = Rules::new("generativelanguage.googleapis.com", "", "gemini-3");
    assert_eq!(
        rules.body(Protocol::Gemini, body.to_vec(), Default::default()),
        body
    );
}

fn compat() -> Reply {
    let rules = Rules::new("localhost", "", "gemini-3");
    Reply::new("m", true).with_repairs(rules.repairs(Protocol::Chat, b"{}"))
}

fn counted_call() -> String {
    let call = json!({"function":{"name":"run","arguments":"{}"}});
    let v = json!({"choices":[{"index":0,"delta":{"tool_calls":[call]}}],"usage":{"completion_tokens":1}});
    format!("data: {v}")
}

#[test]
fn gemini_compat_drops_the_unfinished_line_before_the_recovered_tool_stop() {
    let input = counted_call() + "\n\ndata: {\"choi";
    let mut r = compat();
    let mut out = vec![];
    for byte in input.as_bytes() {
        r.read(Some(std::slice::from_ref(byte)), &mut out).unwrap();
    }
    r.read(None, &mut out).unwrap();
    let s = String::from_utf8(out).unwrap();
    let frames: Vec<Value> = s
        .lines()
        .filter_map(|l| l.strip_prefix("data: "))
        .filter(|v| *v != "[DONE]")
        .map(|v| serde_json::from_str(v).unwrap())
        .collect();
    assert_eq!(frames.len(), 2);
    let call = &frames[0]["choices"][0]["delta"]["tool_calls"][0];
    assert_eq!(call["index"], 0);
    assert!(call["id"].as_str().unwrap().starts_with("call_"));
    assert_eq!(frames[1]["choices"][0]["finish_reason"], "tool_calls");
    assert!(s.ends_with("data: [DONE]\n\n"));
}

#[test]
fn gemini_compat_observes_the_stop_beyond_the_preview() {
    let text = "文".repeat(24000);
    let frame = json!({"choices":[{"index":0,"delta":{"content":text},"finish_reason":"stop"}],"usage":{"prompt_tokens":10,"completion_tokens":16000}});
    let input = format!("data: {frame}\n\ndata: [DONE]\n\n");
    for width in [1, 65535, 65536, 65537, input.len()] {
        let mut reply = compat();
        let mut out = vec![];
        for bytes in input.as_bytes().chunks(width) {
            reply.read(Some(bytes), &mut out).unwrap();
        }
        assert!(reply.complete());
        assert!(out == input.as_bytes());
    }
}

#[test]
fn gemini_compat_transport_reset_never_synthesizes_success() {
    let mut r = compat();
    let mut out = vec![];
    r.read(Some(counted_call().as_bytes()), &mut out).unwrap();
    assert_eq!(r.interrupted(&mut out), Error::Read);
    let s = String::from_utf8(out).unwrap();
    assert!(s.contains("run"));
    assert!(!s.contains("finish_reason"));
    assert!(!s.contains("[DONE]"));
}
