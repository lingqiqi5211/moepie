//! Reply tests compare the bytes seen by a client, including object arguments.
use moepie_protocol::reply::ReplyMeta;
use moepie_protocol::{
    Protocol::{self, Chat, Messages, Responses},
    reply::{self, Translation},
};
use serde_json::{Value, json};

const EXACT: &str = r#"{"n":12345678901234567890123,"z":1.50,"a":1}"#;
fn codec(client: Protocol, upstream: Protocol, stream: bool) -> Translation {
    Translation::new(client, upstream, ReplyMeta::new("a/m", "new", 42), stream)
}
fn data(v: Value) -> String {
    format!("data:{v}\r\n\r\n")
}
fn events(raw: &[u8]) -> Vec<Value> {
    std::str::from_utf8(raw)
        .unwrap()
        .lines()
        .filter_map(|s| s.strip_prefix("data: "))
        .filter(|s| *s != "[DONE]")
        .map(|s| serde_json::from_str(s).unwrap())
        .collect()
}
fn translate(client: Protocol, upstream: Protocol, stream: bool, raw: &str) -> Vec<u8> {
    let mut t = codec(client, upstream, stream);
    let mut out = Vec::new();
    for b in raw.as_bytes().chunks(1) {
        t.read(Some(b), &mut out).unwrap();
    }
    t.read(None, &mut out).unwrap();
    assert!(t.complete());
    assert_eq!(
        out,
        codec(client, upstream, stream)
            .push(raw.as_bytes())
            .unwrap()
    );
    out
}

#[test]
fn only_messages_upstreams_use_the_error_event_name() {
    let record = b"event: error\ndata: {\"message\":\"fixture error\"}\n\n";
    for (client, source) in [(Responses, Chat), (Chat, Responses)] {
        let mut first = codec(client, source, true);
        assert!(first.push(record).unwrap().is_empty());
        assert!(matches!(
            codec(client, Messages, true).push(record),
            Err(reply::Error::Failed(_))
        ));
    }
    let mut native = reply::Messages::new("m");
    assert!(matches!(
        native.read(Some(record), &mut Vec::new()),
        Err(reply::Error::Failed(_))
    ));
}

#[test]
fn chat_and_responses_inline_arguments_keep_original_spelling() {
    for source in [Chat, Responses] {
        for form in [EXACT.to_owned(), serde_json::to_string(EXACT).unwrap()] {
            let call = if source == Chat {
                json!({"type":"function","id":"call_1","function":{"name":"f","arguments":"INPUT"}})
            } else {
                json!({"id":"fc_1","type":"function_call","call_id":"call_1","name":"f","arguments":"INPUT"})
            };
            let (full, wire) = if source == Chat {
                let m = json!({"tool_calls":[call]});
                (
                    json!({"choices":[{"message":m,"finish_reason":"tool_calls"}]}),
                    data(json!({"choices":[{"delta":m,"finish_reason":"tool_calls"}]}))
                        + "data: [DONE]\n\n",
                )
            } else {
                let v = json!({"status":"completed","output":[call]});
                (
                    v.clone(),
                    data(json!({"type":"response.completed","response":v})),
                )
            };
            let fill = |s: String| s.replace("\"INPUT\"", &form);
            for streaming in [true, false] {
                let complete = codec(Messages, source, streaming)
                    .whole(fill(full.to_string()).as_bytes())
                    .unwrap();
                for out in [
                    complete,
                    translate(Messages, source, streaming, &fill(wire.clone())),
                ] {
                    if streaming {
                        let chunks = events(&out);
                        let text: String = chunks
                            .iter()
                            .filter_map(|e| e["delta"]["partial_json"].as_str())
                            .collect();
                        assert_eq!(text, EXACT);
                    } else {
                        let raw = String::from_utf8(out).unwrap();
                        assert!(raw.contains(&format!("\"input\":{EXACT}")), "{raw}");
                    }
                }
            }
        }
    }
}

#[test]
fn responses_parallel_fragments_finish_as_consecutive_blocks() {
    let mut s = String::new();
    for i in [0, 1] {
        s += &data(
            json!({"type":"response.output_item.added","output_index":i,"item":{"id":format!("fc_{i}"),"type":"function_call","call_id":format!("call{i}"),"name":"run","arguments":""}}),
        );
    }
    for (i, d) in [(0, "{\"x\":"), (1, "{\"y\":"), (1, "2}"), (0, "1}")] {
        s += &data(
            json!({"type":"response.function_call_arguments.delta","item_id":format!("fc_{i}"),"output_index":i,"delta":d}),
        );
    }
    s += &data(json!({"type":"response.completed","response":{"status":"completed","output":[]}}));
    let mut raw = [String::new(), String::new()];
    let mut index = 0;
    for v in events(&translate(Messages, Responses, true, &s)) {
        if let Some(slot) = v["index"].as_u64() {
            assert_eq!(slot, index as u64);
        }
        match v["type"].as_str().unwrap() {
            "content_block_start" => assert_eq!(v["content_block"]["id"], format!("call{index}")),
            "content_block_delta" => raw[index] += v["delta"]["partial_json"].as_str().unwrap(),
            "content_block_stop" => index += 1,
            "message_delta" => assert_eq!(v["delta"]["stop_reason"], "tool_use"),
            _ => (),
        }
    }
    assert_eq!(index, 2);
    assert_eq!(raw, [r#"{"x":1}"#, r#"{"y":2}"#]);
    let v: Value = serde_json::from_slice(&translate(Messages, Responses, false, &s)).unwrap();
    assert_eq!(v["content"][0]["input"], json!({"x":1}));
    assert_eq!(v["content"][1]["input"], json!({"y":2}));
}

#[test]
fn usage_includes_early_cache_counts_and_ignores_late_padding() {
    let first = json!({"input_tokens":3,"cache_read_input_tokens":5,"cache_creation":{"ephemeral_1h_input_tokens":4,"ephemeral_5m_input_tokens":2}});
    for reason in [
        "end_turn",
        "max_tokens",
        "refusal",
        "model_context_window_exceeded",
        "stop_sequence",
    ] {
        let s = data(json!({"type":"message_start","message":{"usage":first}}))
            + &data(
                json!({"type":"content_block_delta","delta":{"type":"text_delta","text":"汉🪶"}}),
            )
            + &data(
                json!({"type":"message_delta","delta":{"stop_reason":reason},"usage":{"input_tokens":0,"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":9}}),
            )
            + &data(json!({"type":"message_stop"}));
        let (chat, resp) = match reason {
            "refusal" => ("content_filter", Some("content_filter")),
            "max_tokens" | "model_context_window_exceeded" => ("length", Some("max_output_tokens")),
            _ => ("stop", None),
        };
        for client in [Chat, Responses] {
            for stream in [true, false] {
                let bytes = translate(client, Messages, stream, &s);
                let frames = if stream {
                    events(&bytes)
                } else {
                    vec![serde_json::from_slice(&bytes).unwrap()]
                };
                let mut v = frames.last().unwrap();
                if client == Responses && stream {
                    v = &v["response"];
                }
                let u = &v["usage"];
                let (input, details) = if client == Chat {
                    assert!(
                        frames
                            .iter()
                            .any(|e| e["choices"][0]["finish_reason"] == chat)
                    );
                    ("prompt_tokens", "prompt_tokens_details")
                } else {
                    assert_eq!(v["incomplete_details"]["reason"].as_str(), resp);
                    ("input_tokens", "input_tokens_details")
                };
                assert_eq!(u[input], 14);
                assert_eq!(u["total_tokens"], 23);
                assert_eq!(u[details]["cached_tokens"], 5);
                assert_eq!(u[details]["cache_write_tokens"], 6);
                assert!(String::from_utf8(bytes).unwrap().contains("汉🪶"));
            }
        }
    }
}

#[test]
fn messages_usage_excludes_hits_and_fills_in_both_events() {
    for source in [Chat, Responses] {
        let u = json!({"cached_tokens":6,"cache_write_tokens":3});
        let s = if source == Chat {
            data(
                json!({"choices":[],"usage":{"prompt_tokens":19,"prompt_tokens_details":u,"cache_creation":{"ephemeral_1h_input_tokens":2}}}),
            ) + &data(
                json!({"choices":[{"delta":{"content":"done"},"finish_reason":"length"}],"usage":{"completion_tokens":7}}),
            ) + "data:[DONE]\n\n"
        } else {
            data(
                json!({"type":"response.created","response":{"usage":{"input_tokens":19,"input_tokens_details":u,"cache_creation":{"ephemeral_1h_input_tokens":2}}}}),
            ) + &data(
                json!({"type":"response.incomplete","response":{"status":"incomplete","incomplete_details":{"reason":"max_output_tokens"},"usage":{"output_tokens":7}}}),
            )
        };
        let frames = events(&translate(Messages, source, true, &s));
        let delta = frames
            .iter()
            .find(|v| v["type"] == "message_delta")
            .unwrap();
        let body: Value = serde_json::from_slice(&translate(Messages, source, false, &s)).unwrap();
        for u in [
            &frames[0]["message"]["usage"],
            &delta["usage"],
            &body["usage"],
        ] {
            assert_eq!(u["input_tokens"], 10);
            assert_eq!(u["cache_read_input_tokens"], 6);
            assert_eq!(u["cache_creation_input_tokens"], 3);
            assert_eq!(
                u["cache_creation"],
                json!({"ephemeral_5m_input_tokens":1,"ephemeral_1h_input_tokens":2})
            );
        }
        assert_eq!(delta["usage"]["output_tokens"], 7);
        assert_eq!(body["stop_reason"], "max_tokens");
    }
}

#[test]
fn message_start_reports_only_prompt_counts_and_a_message_id() {
    for (id, want) in [
        ("chatcmpl-123", "msg_123"),
        ("msg_abc", "msg_abc"),
        ("c", "msg_c"),
        ("", "msg_new"),
    ] {
        for early in [true, false] {
            let mut first = json!({"id":id,"choices":[{"delta":{"content":"a"}}]});
            let mut u = json!({"prompt_tokens":100,"completion_tokens":1,"prompt_tokens_details":{"cached_tokens":40}});
            if early {
                first["usage"] = u.clone();
            }
            u["completion_tokens"] = 10.into();
            let s = data(first)
                + &data(json!({"choices":[{"delta":{"content":"b"},"finish_reason":"stop"}]}))
                + &data(json!({"choices":[],"usage":u}))
                + "data: [DONE]\n\n";
            let frames = events(&translate(Messages, Chat, true, &s));
            let start = &frames[0]["message"];
            assert_eq!(start["id"], want);
            assert_eq!(start["usage"]["input_tokens"], if early { 60 } else { 0 });
            assert_eq!(
                start["usage"]["cache_read_input_tokens"],
                if early { 40 } else { 0 }
            );
            assert_eq!(start["usage"]["output_tokens"], 0);
            let end = &frames[frames.len() - 2]["usage"];
            assert_eq!(end["input_tokens"], 60);
            assert_eq!(end["cache_read_input_tokens"], 40);
            assert_eq!(end["output_tokens"], 10);
            let whole: Value =
                serde_json::from_slice(&translate(Messages, Chat, false, &s)).unwrap();
            assert_eq!(whole["id"], want);
            assert_eq!(whole["usage"], *end);
        }
    }
}

#[test]
fn native_signature_repair_does_not_reserialize_other_fields() {
    let mut pass = reply::Messages::new("m");
    let answer = r#"{"content":[{"type":"thinking","signature":null,"extra":1.50},{"type":"redacted_thinking","data":"kept"},{"type":"thinking","signature":"x\u003d","thinking":""}]}"#;
    let raw = String::from_utf8(pass.whole(answer.as_bytes()).unwrap()).unwrap();
    assert_eq!(
        raw,
        answer
            .replace("null", "\"\"")
            .replace("1.50}", "1.50,\"thinking\":\"\"}")
    );
    let frame = "data: {\"type\":\"content_block_start\",\"content_block\":{\"type\":\"thinking\",\"thinking\":\"汉🪶\",\"x\":1.50}}\n\ndata: {\"type\":\"message_stop\"}";
    let mut out = vec![];
    for part in frame.as_bytes().chunks(1) {
        pass.read(Some(part), &mut out).unwrap();
    }
    pass.read(None, &mut out).unwrap();
    assert_eq!(
        String::from_utf8(out).unwrap(),
        frame.replace("1.50}", "1.50,\"signature\":\"\"}") + "\n\n"
    );
}
