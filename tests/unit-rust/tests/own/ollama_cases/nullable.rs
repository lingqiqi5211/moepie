use super::*;
#[test]
fn nullable_history_and_wrapped_images() {
    let v = json!({"model":"a/x","messages":[{"role":"assistant","content":null,"thinking":null,"tool_calls":[{"id":null,"function":{"name":"f","arguments":null}}]},{"role":"tool","tool_call_id":null,"tool_name":"f","content":null}]});
    let out = prepare(v, Mode::Chat).unwrap();
    let got: Value = serde_json::from_slice(&out.body).unwrap();
    assert!(got["messages"][0]["content"].is_null());
    assert_eq!(got["messages"][1]["tool_call_id"], "call_0_0");
    assert_eq!(got["messages"][1]["content"], "");
    let out = prepare(
        json!({"model":"a/x","system":null,"prompt":null,"images":["/9j/\r\nAAAA"]}),
        Mode::Generate,
    )
    .unwrap();
    let got: Value = serde_json::from_slice(&out.body).unwrap();
    assert_eq!(
        got["messages"][0]["content"][0]["image_url"]["url"],
        "data:image/jpeg;base64,/9j/\r\nAAAA"
    );
}
#[test]
fn wrapped_image_type() {
    let out = prepare(
        json!({"model":"a/x","images":["/9j/\nAAAA"]}),
        Mode::Generate,
    )
    .unwrap();
    let got: Value = serde_json::from_slice(&out.body).unwrap();
    assert_eq!(
        got["messages"][0]["content"][0]["image_url"]["url"],
        "data:image/jpeg;base64,/9j/\nAAAA"
    );
}
#[test]
fn explicit_nulls_in_chat_reply() {
    let out=chat(false).whole(br#"{"error":null,"choices":[{"message":{"content":"answer","tool_calls":[{"index":null,"function":{"name":"f"}}]}}]}"#,now()).unwrap();
    let row = &lines(&out)[0];
    assert_eq!(row["message"]["content"], "answer");
    assert_eq!(row["message"]["tool_calls"][0]["function"]["name"], "f");
    let mut w = chat(true);
    let part = w
        .push(
            b"data: {\"error\":null,\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\n",
            now(),
        )
        .unwrap();
    assert_eq!(lines(&part)[0]["message"]["content"], "ok");
    assert_eq!(lines(&w.finish(now()).unwrap())[0]["done"], true);
}
#[test]
fn named_error_is_terminal() {
    for stream in [true, false] {
        let mut w = chat(stream);
        let mut out = Vec::new();
        for c in b"event: error\ndata: {\"message\":\"overloaded\"}\n\ndata: [DONE]\n\n".chunks(3) {
            out.extend(w.push(c, now()).unwrap())
        }
        out.extend(w.finish(now()).unwrap());
        assert_eq!(lines(&out), [json!({"error":"overloaded"})]);
    }
}
