use moepie_protocol::chat::{Reply, Request};

#[test]
fn changes_only_the_chat_model_and_direct_message_roles() {
    let body = r#"{ "messages":[{"role":"developer","content":"<developer> 中文"},
        {"role":"assistant","tool_calls":[{"id":"1","function":{"arguments":"{\"model\":7}"}}]},
        {"role":"user","content":[{"role":"developer","model":"don't touch"}]}],
        "n":12345678901234567890, "temperature":1.20e-1, "model":" shop/abc ", "stream":true }"#;
    let request = Request::parse(body.as_bytes()).unwrap();
    assert_eq!(request.model, "shop/abc");
    let expected = body
        .replacen(r#""developer""#, r#""system""#, 1)
        .replace(" shop/abc ", r#"abc\"2"#);
    assert_eq!(request.upstream("abc\"2"), expected.as_bytes());
}

#[test]
fn ambiguous_or_invalid_envelopes_never_select_a_provider() {
    for body in [
        "",
        "{}",
        "null",
        "[]",
        r#"["foo"]"#,
        r#"{"model":null}"#,
        r#"{"model":"   "}"#,
        r#"{"model":"a","model":"b"}"#,
        r#"{"model":"a","stream":"true"}"#,
        r#"{"model":"a","messages":[}"#,
        r#"{"model":"a"}{}"#,
        r#"{"nested":{"model":"a"}}"#,
    ] {
        assert!(Request::parse(body.as_bytes()).is_none(), "{body}");
    }
}

fn all_splits(body: &str, expected: &str, sse: bool) {
    for split in 0..=body.len() {
        let mut reply = Reply::new("p/a\"b", sse);
        let (a, b) = body.as_bytes().split_at(split);
        let mut bytes = reply.push(a);
        bytes.extend(reply.push(b));
        bytes.extend(reply.finish());
        assert_eq!(bytes, expected.as_bytes(), "cut after byte {split}");
    }
}

#[test]
fn restores_the_top_level_model_across_every_json_and_sse_split() {
    let obj = r#"{ "nested":{"model":"private"}, "中文":[0,1], "model":"upstream", "choices":[{"delta":{"content":"model"}}] }"#;
    let expected = obj.replace("upstream", r#"p/a\"b"#);
    all_splits(obj, &expected, false);
    let sse =
        format!(": keepalive\r\nevent: delta\r\ndata:{obj}\r\n\r\ndata: {obj}\n\ndata: [DONE]\n\n");
    all_splits(&sse, &sse.replace(obj, &expected), true);
    all_splits(&format!("data: {obj}"), &format!("data: {expected}"), true);
}

#[test]
fn leaves_unknown_events_and_non_string_models_alone() {
    for body in [
        r#"{"model":null}"#,
        r#"{"model":{"model":"m"}}"#,
        r#"{"x":[{"model":"m"}]}"#,
    ] {
        all_splits(body, body, false);
    }
    let events = ": {\"model\":\"m\"}\n\ndata: [DONE]\n\ndata: not json\n\n";
    all_splits(events, events, true);
}

#[test]
fn late_json_model_is_replaced_without_holding_the_message() {
    let mut reply = Reply::new("p/a\"b", false);
    let start = br#"{"messages":[{"model":"other","content":""#;
    let mut bytes = reply.push(start);
    let payload = vec![b'x'; 96 * 1024];
    bytes.extend(reply.push(&payload));
    assert_eq!(bytes.len(), start.len() + payload.len());
    assert!(bytes.starts_with(start) && bytes.ends_with(&payload));
    let tail = r#"escaped \"model\":\"text\""}], "mo\u0064el" : "vend\"or", "n":1.20e-1}"#;
    let mut end = Vec::new();
    for byte in tail.as_bytes().chunks(1) {
        end.extend(reply.push(byte));
    }
    end.extend(reply.finish());
    assert_eq!(end, tail.replace(r#"vend\"or"#, r#"p/a\"b"#).as_bytes());
}

#[test]
fn large_sse_records_progress_and_the_next_record_can_still_be_rewritten() {
    let mut reply = Reply::new("p/m", true);
    let mut out = reply.push(b"data: {\"model\":\"m\",\"delta\":\"");
    let payload = vec![b'X'; 100_000];
    out.extend(reply.push(&payload));
    assert!(out.starts_with(b"data: {\"model\":\"p/m\",\"delta\":\""));
    assert!(out.ends_with(&payload));
    let end = reply.push(b"\"}\n\ndata: {\"model\":\"m\"}\n\n");
    assert_eq!(end, b"\"}\n\ndata: {\"model\":\"p/m\"}\n\n");
    assert!(reply.finish().is_empty());
}
