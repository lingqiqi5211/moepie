use super::*;

const CALL: &str = "<tool_call>run</tool_call>";

#[test]
fn done_releases_the_marker_before_eof() {
    let mut r = relay(Protocol::Chat);
    let text = "<tool_call>ru";
    let first = send(&mut r, &delta(Protocol::Chat, text), false);
    assert!(first.trim().is_empty());
    let done = send(&mut r, "data: [DONE]\n\n", false);
    let before = done.strip_suffix("data: [DONE]\n\n").unwrap();
    assert_eq!(rows(before)[0]["choices"][0]["delta"]["content"], text);
    assert_eq!(send(&mut r, "", true), "");
}

#[test]
fn messages_server_tools_suppress_written_calls() {
    let tool = json!({"type":"server_tool_use","name":"run","id":"srv","input":{}});
    let text = json!({"type":"text","text":CALL});
    let body = json!({"content":[tool,text],"stop_reason":"end_turn"})
        .to_string()
        .into_bytes();
    assert_eq!(relay(Protocol::Messages).whole(body.clone()).unwrap(), body);
    let mut r = relay(Protocol::Messages);
    let mut raw = String::new();
    for (i, part) in [tool, text].into_iter().enumerate() {
        raw += &frame(&json!({"type":"content_block_start","index":i,"content_block":part}));
        raw += &frame(&json!({"type":"content_block_stop","index":i}));
    }
    raw += &frame(&json!({"type":"message_delta","delta":{"stop_reason":"end_turn"}}));
    let out = send(&mut r, &raw, true);
    assert!(
        out.contains(CALL) && out.contains("end_turn") && !out.contains(r#""type":"tool_use""#),
        "{out}"
    );
}

#[test]
fn gemini_finished_candidate_releases_its_native_call_state() {
    let mut r = relay(Protocol::Gemini);
    let first = frame(
        &json!({"candidates":[{"index":1,"content":{"parts":[{"functionCall":{"name":"original","args":{}}}]},"finishReason":"STOP"}]}),
    );
    assert_eq!(send(&mut r, &first, false), first);
    let next = frame(
        &json!({"candidates":[{"index":1,"content":{"parts":[{"text":CALL}]},"finishReason":"STOP"}]}),
    );
    let out = send(&mut r, &next, true);
    assert_eq!(
        rows(&out)[0]["candidates"][0]["content"]["parts"][0]["functionCall"]["name"],
        "run"
    );
}

#[test]
fn gemini_wrapper_preserves_metadata_outside_the_candidate() {
    let mut v = json!({"trace":"keep","response":{"candidates":[{"content":{"parts":[{"text":CALL}]},"finishReason":"STOP"}]}});
    let raw = relay(Protocol::Gemini)
        .whole(v.to_string().into_bytes())
        .unwrap();
    let out = send(&mut relay(Protocol::Gemini), &frame(&v), true);
    v["response"]["candidates"][0]["content"]["parts"][0] =
        json!({"functionCall":{"name":"run","args":{}}});
    assert_eq!(serde_json::from_slice::<Value>(&raw).unwrap(), v);
    assert_eq!(rows(&out), [v]);
}
