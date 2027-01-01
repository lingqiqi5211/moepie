use super::*;
use moepie_protocol::{
    Protocol,
    reply::{ReplyMeta, Translation},
};

fn event(value: Value) -> Record {
    Record::StreamEvent { event: value }
}

fn finish() -> Record {
    Record::Result {
        subtype: "success".into(),
        is_error: false,
        api_error_status: None,
        result: None,
        errors: Vec::new(),
        structured_output: None,
    }
}

fn assistant(content: Value) -> Record {
    Record::Assistant {
        message: json!({
            "id":"msg_synthetic", "type":"message", "role":"assistant", "model":"claude-test",
            "content":content,"stop_reason":"end_turn","usage":{"input_tokens":7,"output_tokens":3}
        }),
        sidechain: false,
    }
}

#[test]
fn streamed_reply_holds_its_terminal_marker_until_cli_result() {
    let mut reply = Reply::new("claude-test".into(), false);
    for value in [
        json!({"type":"message_start","message":{"id":"msg_synthetic"}}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"answer"}}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":3}}),
    ] {
        assert!(matches!(
            reply.receive(event(value)).unwrap(),
            Output::Bytes(_)
        ));
    }
    assert!(matches!(
        reply
            .receive(event(json!({"type":"message_stop"})))
            .unwrap(),
        Output::Waiting
    ));
    assert!(matches!(
        reply
            .receive(assistant(json!([{"type":"text","text":"duplicate"}])))
            .unwrap(),
        Output::Waiting
    ));
    let Output::Finished(bytes) = reply.receive(finish()).unwrap() else {
        panic!("missing completion")
    };
    assert_eq!(
        bytes,
        b"event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"
    );
}

#[test]
fn whole_duplicate_assistant_rows_use_one_messages_reply() {
    let mut reply = Reply::new("claude-test".into(), false);
    for _ in 0..2 {
        reply
            .receive(assistant(json!([{"type":"text","text":"answer"}])))
            .unwrap();
    }
    let Output::Finished(bytes) = reply.receive(finish()).unwrap() else {
        panic!("missing completion")
    };
    let mut encode = Translation::new(
        Protocol::Messages,
        Protocol::Messages,
        ReplyMeta::new("claude-test", "msg_fallback", 0),
        false,
    );
    let body: Value = serde_json::from_slice(&encode.push(&bytes).unwrap()).unwrap();
    assert_eq!(body["content"], json!([{"type":"text","text":"answer"}]));
    assert_eq!(body["usage"]["input_tokens"], 7);
    assert_eq!(body["usage"]["output_tokens"], 3);
}

#[test]
fn verified_text_can_start_a_reply_but_its_cli_result_must_finish_it() {
    let mut reply = Reply::new("claude-test".into(), false);
    let text = || assistant(json!([{"type":"text","text":"answer"}]));
    assert!(matches!(reply.release_text().unwrap(), Output::Waiting));
    reply.receive(text()).unwrap();
    let Output::Bytes(mut body) = reply.release_text().unwrap() else {
        panic!("missing verified text");
    };
    let head = str::from_utf8(&body).unwrap();
    assert!(head.contains("answer") && !head.contains("event: message_stop"));
    reply.receive(text()).unwrap();
    assert!(matches!(reply.release_text().unwrap(), Output::Waiting));
    let Output::Finished(tail) = reply.receive(finish()).unwrap() else {
        panic!("missing completion");
    };
    body.extend(tail);
    let mut reference = Reply::new("claude-test".into(), false);
    reference.receive(text()).unwrap();
    assert!(
        matches!(reference.receive(finish()).unwrap(), Output::Finished(expected) if expected == body)
    );
}

#[test]
fn incomplete_or_tool_assistant_records_do_not_release_text() {
    for (reason, content) in [
        (Value::Null, json!([{"type":"text","text":"draft"}])),
        (json!("end_turn"), json!([{"type":"text","text":"  "}])),
        (
            json!("tool_use"),
            json!([{"type":"text","text":"tool preamble"}, {"type":"tool_use","id":"unchecked"}]),
        ),
    ] {
        let Record::Assistant { mut message, .. } = assistant(content) else {
            unreachable!()
        };
        message["stop_reason"] = reason;
        let mut reply = Reply::new("claude-test".into(), false);
        reply
            .receive(Record::Assistant {
                message,
                sidechain: false,
            })
            .unwrap();
        assert!(matches!(reply.release_text().unwrap(), Output::Waiting));
    }
}

#[test]
fn final_assistant_update_cannot_replace_the_already_delivered_frames() {
    let mut reply = Reply::new("claude-test".into(), false);
    let text = || assistant(json!([{"type":"text","text":"answer"}]));
    reply.receive(text()).unwrap();
    assert!(matches!(reply.release_text().unwrap(), Output::Bytes(_)));
    let Record::Assistant { mut message, .. } = text() else {
        unreachable!()
    };
    message["usage"]["input_tokens"] = 999.into();
    reply
        .receive(Record::Assistant {
            message,
            sidechain: false,
        })
        .unwrap();
    assert!(reply.receive(finish()).is_err());
}

#[test]
fn written_call_appended_after_text_is_released_cannot_trigger_correction() {
    let mut reply = Reply::new("claude-test".into(), false).with_correction(true);
    reply
        .receive(assistant(json!([{"type":"text","text":"published\n"}])))
        .unwrap();
    assert!(matches!(reply.release_text().unwrap(), Output::Bytes(_)));
    reply
        .receive(assistant(
            json!([{"type":"text","text":"<invoke name=\"lookup\">"}]),
        ))
        .unwrap();
    assert!(reply.receive(finish()).is_err());
}

#[test]
fn gone_input_after_success_returns_written_text_verbatim() {
    let mut reply = Reply::new("claude-test".into(), false).with_correction(true);
    let text = "<invoke name=\"lookup\">";
    reply
        .receive(assistant(json!([{"type":"text","text":text}])))
        .unwrap();
    assert!(matches!(reply.receive(finish()).unwrap(), Output::Correct));
    let Output::Finished(bytes) = reply.correction_unavailable().unwrap() else {
        panic!("an unavailable input must finish the original reply");
    };
    let mut decoder = Translation::new(
        Protocol::Messages,
        Protocol::Messages,
        ReplyMeta::new("claude-test", "msg_fallback", 0),
        false,
    );
    let out: Value = serde_json::from_slice(&decoder.push(&bytes).unwrap()).unwrap();
    assert_eq!(out["content"], json!([{"type":"text","text":text}]));
    assert_eq!(out["stop_reason"], "end_turn");
}

#[test]
fn released_text_cannot_be_reinterpreted_as_a_tool_round() {
    let mut reply = Reply::new("claude-test".into(), false);
    reply
        .receive(assistant(json!([{"type":"text","text":"answer"}])))
        .unwrap();
    assert!(matches!(reply.release_text().unwrap(), Output::Bytes(_)));
    let Record::Assistant { mut message, .. } =
        assistant(json!([{"type":"tool_use","id":"unchecked"}]))
    else {
        unreachable!()
    };
    message["stop_reason"] = "tool_use".into();
    assert!(
        reply
            .receive(Record::Assistant {
                message,
                sidechain: false
            })
            .is_err()
    );
    assert!(reply.take_tool_message().is_none());
}

#[test]
fn cli_error_or_incomplete_stream_cannot_become_success() {
    let mut reply = Reply::new("claude-test".into(), false);
    reply
        .receive(event(
            json!({"type":"message_start","message":{"id":"msg_synthetic"}}),
        ))
        .unwrap();
    assert!(
        reply
            .receive(event(json!({"type":"message_stop"})))
            .is_err()
    );
    assert!(reply.receive(finish()).is_err());
    let result = Record::Result {
        subtype: "error_during_execution".into(),
        is_error: true,
        api_error_status: Some(429),
        result: None,
        errors: Vec::new(),
        structured_output: None,
    };
    assert!(matches!(
        reply.receive(result).unwrap(),
        Output::Failed(failure) if failure.status.as_u16() == 429
    ));
}

#[test]
fn cli_error_result_recovers_missing_status_from_known_diagnostics() {
    for (diagnostic, status) in [
        ("Not logged in · Please run /login", 401),
        ("Prompt is too long", 400),
    ] {
        let mut reply = Reply::new("claude-test".into(), false);
        let result =
            serde_json::from_value(json!({"type":"result", "subtype":"error_during_execution",
            "is_error":true, "result":diagnostic}))
            .unwrap();
        assert!(
            matches!(reply.receive(result).unwrap(), Output::Failed(failure) if failure.status.as_u16() == status),
            "{diagnostic}"
        );
    }
}

#[test]
fn schema_reply_uses_the_result_instead_of_assistant_text() {
    let mut reply = Reply::new("claude-test".into(), true);
    reply
        .receive(assistant(json!([{"type":"text","text":"discarded prose"}])))
        .unwrap();
    assert!(reply.receive(finish()).is_err());
    reply
        .receive(assistant(json!([{"type":"text","text":"discarded prose"}])))
        .unwrap();
    let result = Record::Result {
        subtype: "success".into(),
        is_error: false,
        api_error_status: None,
        result: None,
        errors: Vec::new(),
        structured_output: Some(json!({"answer":7})),
    };
    let Output::Finished(bytes) = reply.receive(result).unwrap() else {
        panic!("missing schema reply")
    };
    let mut encode = Translation::new(
        Protocol::Messages,
        Protocol::Messages,
        ReplyMeta::new("claude-test", "msg_fallback", 0),
        false,
    );
    let body: Value = serde_json::from_slice(&encode.push(&bytes).unwrap()).unwrap();
    assert_eq!(body["content"][0]["text"], "{\"answer\":7}");
}
