use moepie_gateway::tool_loop::{detect, tail};
use moepie_protocol::{
    Protocol,
    request::{self, InputError},
};
use serde_json::{Value, json};
use std::borrow::Cow;

const PROTOCOLS: [Protocol; 4] = [
    Protocol::Chat,
    Protocol::Responses,
    Protocol::Messages,
    Protocol::Gemini,
];
fn key(p: Protocol) -> &'static str {
    match p {
        Protocol::Chat | Protocol::Messages => "messages",
        Protocol::Responses => "input",
        Protocol::Gemini => "contents",
    }
}
fn pair(p: Protocol, n: usize, result: &str) -> [Value; 2] {
    let id = format!("c{n}");
    let args = if n.is_multiple_of(2) {
        r#"{"path":"file","lines":2}"#
    } else {
        r#"{ "lines": 2, "path":"file" }"#
    };
    let input: Value = serde_json::from_str(args).unwrap();
    match p {
        Protocol::Chat => [
            json!({"role":"assistant","tool_calls":[{"id":id,"type":"function","function":{"name":"read","arguments":args}}]}),
            json!({"role":"tool","tool_call_id":id,"content":result}),
        ],
        Protocol::Responses => [
            json!({"type":"function_call","call_id":id,"name":"read","arguments":args}),
            json!({"type":"function_call_output","call_id":id,"output":result}),
        ],
        Protocol::Messages => [
            json!({"role":"assistant","content":[{"type":"text","text":format!("attempt {n}")},{"type":"tool_use","id":id,"name":"read","input":input}]}),
            json!({"role":"user","content":[{"type":"tool_result","tool_use_id":id,"content":result}]}),
        ],
        Protocol::Gemini => [
            json!({"role":"model","parts":[{"functionCall":{"name":"read","args":input}}]}),
            json!({"role":"user","parts":[{"functionResponse":{"name":"read","response":{"output":result}}}]}),
        ],
    }
}
fn history(p: Protocol, progress: usize, repeats: usize) -> Value {
    let mut items = vec![json!({"role":"user","content":"help","parts":[{"text":"help"}]})];
    for n in 0..progress + repeats {
        let result = if n < progress {
            format!("done {n}")
        } else {
            format!(
                "Chunk ID: id{n}\nWall time: {n}.1 seconds\n{{\"duration_seconds\":{n}e-2}}\noutput"
            )
        };
        items.extend(pair(p, n, &result));
    }
    json!({"model":"m","max_tokens":1000,(key(p)):items})
}
fn assert_guard_only(p: Protocol, body: &Value, error: InputError) {
    let raw = body.to_string();
    assert_eq!(request::parse(p, raw.as_bytes()).err(), Some(error));
    assert_eq!(detect(p, raw.as_bytes(), true).map(|l| l.turns), Some(8));
}

#[test]
fn incomplete_timing_labels_are_distinct_results() {
    let p = Protocol::Chat;
    for (complete, incomplete) in [
        ("Chunk ID: abc output", "Chunk ID:  output"),
        ("Wall time: 2 seconds", "Wall time:  seconds"),
    ] {
        let mut body = history(p, 0, 8);
        for i in (2..=16).step_by(2) {
            body["messages"][i]["content"] = json!(complete);
        }
        let run = |b: &Value| detect(p, b.to_string().as_bytes(), true).map(|l| l.turns);
        assert_eq!(run(&body), Some(8));
        body["messages"][16]["content"] = json!(incomplete);
        assert_eq!(run(&body), None);
    }
}

#[test]
fn fewer_than_eight_wire_markers_pass_through() {
    let p = Protocol::Chat;
    let raw = history(p, 0, 8).to_string();
    assert_eq!(detect(p, raw.as_bytes(), true).unwrap().turns, 8);
    let escaped = raw.replacen("tool_call_id", r"tool_call_\u0069d", 1);
    assert_eq!(
        serde_json::from_str::<Value>(&escaped).unwrap(),
        history(p, 0, 8)
    );
    assert!(detect(p, escaped.as_bytes(), true).is_none());
}

#[test]
fn timing_in_user_text_is_progress() {
    let p = Protocol::Messages;
    let mut body = history(p, 0, 8);
    for i in (2..=16).step_by(2) {
        body["messages"][i]["content"]
            .as_array_mut()
            .unwrap()
            .push(json!({"type":"text","text":"Wall time: 1.1 seconds"}));
    }
    let run = |b: &Value| detect(p, b.to_string().as_bytes(), true).map(|l| l.turns);
    assert_eq!(run(&body), Some(8));
    body["messages"][16]["content"][1]["text"] = json!("Wall time: 2.1 seconds");
    assert_eq!(run(&body), None);
}

#[test]
fn responses_previous_id_keeps_visible_exchanges() {
    let p = Protocol::Responses;
    let mut body = history(p, 40, 8);
    body["previous_response_id"] = json!("prev");
    assert_guard_only(p, &body, InputError::PreviousResponse("prev".into()));
    body["input"].as_array_mut().unwrap().pop();
    assert!(detect(p, body.to_string().as_bytes(), true).is_none());
}

#[test]
fn responses_user_image_handle_keeps_visible_exchanges() {
    let p = Protocol::Responses;
    let mut body = history(p, 0, 8);
    body["input"][0]["content"] = json!([{"type":"input_image","file_id":"file-a"}]);
    assert_guard_only(p, &body, InputError::ImageHandle);
}

#[test]
fn responses_output_handles_distinguish_progress() {
    let p = Protocol::Responses;
    let mut body = history(p, 0, 8);
    for i in (2..=16).step_by(2) {
        body["input"][i]["output"] = json!([{"type":"input_image","file_id":"file-a"}]);
    }
    assert_guard_only(p, &body, InputError::ImageHandle);
    body["previous_response_id"] = json!("prev");
    assert_guard_only(p, &body, InputError::PreviousResponse("prev".into()));
    body["input"][16]["output"][0]["file_id"] = json!("file-b");
    assert!(detect(p, body.to_string().as_bytes(), true).is_none());
}

#[test]
fn gemini_allowlist_does_not_hide_past_calls() {
    let p = Protocol::Gemini;
    let mut body = history(p, 0, 8);
    body["tools"] = json!([{"functionDeclarations":[{"name":"read"}]}]);
    body["toolConfig"] =
        json!({"functionCallingConfig":{"mode":"ANY","allowedFunctionNames":["other"]}});
    assert_guard_only(p, &body, InputError::NoCallableTools);
    body["contents"][16]["parts"][0]["functionResponse"]["response"]["output"] = json!("new");
    assert!(detect(p, body.to_string().as_bytes(), true).is_none());
}

#[test]
fn after_eight_whole_and_streaming() {
    for p in PROTOCOLS {
        let body = history(p, 60, 8).to_string();
        let guard = detect(p, body.as_bytes(), true).unwrap_or_else(|| panic!("missed {p:?}"));
        assert_eq!(guard.turns, 8);
        assert_eq!(guard.called, r#"read {"lines":2,"path":"file"}"#);
        for stream in [true, false] {
            let answer = String::from_utf8(guard.answer(p, "m", stream, 42).unwrap()).unwrap();
            assert!(
                answer.contains("magpie stopped this turn")
                    && answer.contains("8 times in a row")
                    && answer.contains("file"),
                "{p:?}: {answer}"
            );
            let end = match (p, stream) {
                (Protocol::Chat, true) => "data: [DONE]",
                (Protocol::Chat, false) => r#""finish_reason":"stop""#,
                (Protocol::Messages, true) => r#""type":"message_stop""#,
                (Protocol::Messages, false) => r#""stop_reason":"end_turn""#,
                (Protocol::Responses, true) => r#""type":"response.completed""#,
                (Protocol::Responses, false) => r#""status":"completed""#,
                (Protocol::Gemini, _) => r#""finishReason":"STOP""#,
            };
            assert!(answer.contains(end), "{p:?}: {answer}");
            if stream {
                assert!(answer.contains("data: "));
            } else {
                let reply: Value = serde_json::from_str(&answer).unwrap();
                assert!(reply.is_object());
                if p == Protocol::Responses {
                    assert_eq!(reply["model"], "m");
                    assert_eq!(reply["id"], "resp_msg_magpie_42");
                    assert_eq!(reply["created_at"], 42);
                }
            }
        }
    }
}
#[test]
fn progress_followup_off_and_short_pass() {
    for p in PROTOCOLS {
        let mut body = history(p, 0, 8);
        assert!(detect(p, body.to_string().as_bytes(), false).is_none());
        assert!(detect(p, history(p, 2, 7).to_string().as_bytes(), true).is_none());
        assert!(detect(p, history(p, 200, 0).to_string().as_bytes(), true).is_none());
        let items = body[key(p)].as_array_mut().unwrap();
        let role = if p == Protocol::Gemini {
            "model"
        } else {
            "assistant"
        };
        for (role, text) in [(role, "stopped"), ("user", "continue")] {
            items.push(json!({"role":role,"content":text,"parts":[{"text":text}]}));
        }
        assert!(detect(p, body.to_string().as_bytes(), true).is_none());
        assert!(detect(p, b"not json", true).is_none());
    }
}
#[test]
fn changed_call_result_error_or_user_words_break_the_run() {
    let p = Protocol::Messages;
    let original = history(p, 0, 8);
    for (path, value) in [
        ("/messages/15/content/1/input/path", json!("changed")),
        ("/messages/15/content/1/name", json!("grep")),
        ("/messages/16/content/0/content", json!("other")),
        (
            "/messages/16/content/0",
            json!({"type":"text","text":"go on"}),
        ),
        (
            "/messages/15/content",
            json!([{"type":"text","text":"done"}]),
        ),
    ] {
        let mut body = original.clone();
        *body.pointer_mut(path).unwrap() = value;
        assert!(
            detect(p, body.to_string().as_bytes(), true).is_none(),
            "{path}"
        );
    }
    let mut body = original.clone();
    body["messages"][16]["content"][0]["is_error"] = json!(true);
    assert!(detect(p, body.to_string().as_bytes(), true).is_none());
    let mut body = original;
    body["messages"][16]["content"]
        .as_array_mut()
        .unwrap()
        .push(json!({"type":"text","text":"continue"}));
    assert!(detect(p, body.to_string().as_bytes(), true).is_none());
}
#[test]
fn parallel_calls_pair_by_id_not_order() {
    let mut items = vec![];
    for n in 0..8 {
        let a = format!("a{n}");
        let b = format!("b{n}");
        let mut calls = vec![
            json!({"type":"function_call","name":"left","arguments":"{}","call_id":a}),
            json!({"type":"function_call","name":"right","arguments":"{}","call_id":b}),
        ];
        if n % 2 == 0 {
            calls.reverse();
        }
        items.extend(calls);
        items.push(json!({"type":"function_call_output","call_id":a,"output":"one"}));
        items.push(json!({"type":"function_call_output","call_id":b,"output":"two"}));
    }
    let mut body = json!({"input":items});
    let run = |b: &Value| detect(Protocol::Responses, b.to_string().as_bytes(), true);
    assert_eq!(run(&body).unwrap().called, "left {}; right {}");
    body["input"][30]["output"] = json!("two");
    body["input"][31]["output"] = json!("one");
    assert!(run(&body).is_none());
}
#[test]
fn bounded_raw_tail_preserves_envelope() {
    for p in PROTOCOLS {
        for n in [0usize, 1, 63, 64, 65, 127, 128, 199, 1000, 2000] {
            let items: Vec<_> = (0..n)
                .map(|i| format!(r#"{{ "i": {i},"raw":"a,]" }}"#))
                .collect();
            let wrap =
                |s: String| format!(r#"{{"model":"m", "{}" : [ {s} ] ,"stream":true}}"#, key(p));
            for sep in [",", " , ", ",\n  "] {
                let body = wrap(items.join(sep));
                let result = tail(p, body.as_bytes());
                if n <= 64 {
                    assert!(matches!(result, Cow::Borrowed(_)));
                    assert_eq!(result.as_ref(), body.as_bytes());
                } else {
                    let want = wrap(items[n - 64..].join(","))
                        .replace("[ {", "[{")
                        .replace("} ]", "}]");
                    assert_eq!(result.as_ref(), want.as_bytes());
                    assert_eq!(result.into_owned().capacity(), want.len());
                }
            }
        }
        for body in [
            "{}",
            "[]",
            "not json",
            r#"{"input":"hi"}"#,
            r#"{"messages":null}"#,
        ] {
            assert!(matches!(tail(p, body.as_bytes()), Cow::Borrowed(_)));
        }
    }
}
