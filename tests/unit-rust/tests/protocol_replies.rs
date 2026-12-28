use moepie_protocol::reply::ReplyMeta;
use moepie_protocol::{
    Protocol::{self, Chat, Responses},
    chat::Reply,
    reply::{Error, Responses as Native, Translation},
};
use serde_json::{Value, json};

fn codec(client: Protocol, stream: bool) -> Translation {
    Translation::new(
        client,
        if client == Chat { Responses } else { Chat },
        ReplyMeta::new("p/real", "unique", 1234),
        stream,
    )
}
fn value(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes).unwrap()
}
fn data(bytes: &[u8]) -> Vec<Value> {
    std::str::from_utf8(bytes)
        .unwrap()
        .lines()
        .filter_map(|line| line.strip_prefix("data:"))
        .filter(|s| s.trim() != "[DONE]")
        .map(|s| value(s.as_bytes()))
        .collect()
}
fn frame(v: Value) -> Vec<u8> {
    format!("data: {v}\n\n").into_bytes()
}
const END: &[u8] = b"data: [DONE]\n\n";
const COMPLETED:&[u8]=b"data: {\"type\":\"response.completed\",\"response\":{\"output\":[],\"status\":\"completed\"}}\n\n";

fn split_stream(client: Protocol, input: &[u8], stream: bool) -> Vec<u8> {
    let expected = codec(client, stream).push(input).unwrap();
    for at in 0..=input.len() {
        let mut t = codec(client, stream);
        let mut out = t.push(&input[..at]).unwrap();
        out.extend(t.push(&input[at..]).unwrap());
        t.read(None, &mut out).unwrap();
        assert_eq!(out, expected, "split at {at}");
    }
    expected
}

#[test]
fn chat_encoder_keeps_messages_cache_marker_private() {
    let frames = [
        frame(json!({"type":"message_start","message":{"usage":{"input_tokens":5,"magpie_cache_unknown":true}}})),
        frame(json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":1}})),
        frame(json!({"type":"message_stop"})),
    ].concat();
    for stream in [true, false] {
        let mut t = Translation::new(
            Chat,
            Protocol::Messages,
            ReplyMeta::new("p/m", "id", 1),
            stream,
        );
        let mut out = Vec::new();
        let mut unknown = false;
        t.read_filtered(Some(&frames), &mut out, |events| {
            for e in &events {
                if let moepie_protocol::ir::Event::Usage(u) = e {
                    unknown = u.cache_not_counted();
                }
            }
            events
        })
        .unwrap();
        assert!(t.complete() && unknown);
        assert!(!std::str::from_utf8(&out).unwrap().contains("magpie_"));
        let reply = if stream {
            data(&out).pop().unwrap()
        } else {
            value(&out)
        };
        assert_eq!(reply["usage"]["prompt_tokens"], 5);
        assert_eq!(reply["usage"]["completion_tokens"], 1);
    }
}

#[test]
fn translated_usage_only_shows_the_current_step() {
    use moepie_protocol::ir::{Event, Usage};
    for own in [0, 1371] {
        let output = if own == 0 { 0 } else { 48 };
        let hit = if own == 0 { 0 } else { 1328 };
        let input = [frame(json!({"choices":[{"delta":{"content":"ok"},"finish_reason":"stop"}],
            "usage":{"prompt_tokens":own,"completion_tokens":output,"prompt_tokens_details":{"cached_tokens":hit},
            "magpie_cache_unknown":true,"magpie_deferred":{"prompt_tokens":2619,"completion_tokens":106,"cached_tokens":2533}}})), END.to_vec()].concat();
        for stream in [true, false] {
            let mut t = codec(Protocol::Messages, stream);
            let mut observed = Usage::default();
            let mut out = Vec::new();
            t.read_filtered(Some(&input), &mut out, |events| {
                for event in &events {
                    if let Event::Usage(u) = event {
                        observed.update(*u);
                    }
                }
                events
            })
            .unwrap();
            assert!(t.complete());
            assert_eq!(observed.input, Some(own));
            assert_eq!(observed.cache_not_counted(), hit == 0);
            let d = observed.deferred.unwrap();
            assert_eq!((d.input, d.output, d.cache_read), (2619, 106, 2533));
            assert!(!std::str::from_utf8(&out).unwrap().contains("magpie_"));
            let reply = if stream {
                data(&out)
                    .into_iter()
                    .find(|v| v["type"] == "message_delta")
                    .unwrap()
            } else {
                value(&out)
            };
            assert_eq!(reply["usage"]["input_tokens"], own - hit);
            assert_eq!(reply["usage"]["cache_read_input_tokens"], hit);
            assert_eq!(reply["usage"]["output_tokens"], output);
        }
    }
}

#[test]
fn every_chat_split_produces_one_ordered_responses_stream() {
    let wire = concat!(
        ": ping\r\n\r\n",
        "data: {\"choices\":[{\"index\":\"1\",\"delta\":{\"reasoning_content\":\"想\",\"reasoning\":\"duplicate\"}}]}\r\n\r\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"other\"}},\r\ndata: {\"index\":1.0,\"delta\":{\"content\":\"你好🪶\"}}]}\r\n\r\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"!\"},\"finish_reason\":\"stop\"}]}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":11,\"completion_tokens\":5,\"prompt_cache_hit_tokens\":3,\"completion_tokens_details\":{\"reasoning_tokens\":2}}}\n\ndata: [DONE]\n\n"
    );
    let events = data(&split_stream(Responses, wire.as_bytes(), true));
    for (i, e) in events.iter().enumerate() {
        assert_eq!(e["sequence_number"], i);
    }
    assert_eq!(events[0]["type"], "response.created");
    assert_eq!(events.last().unwrap()["type"], "response.completed");
    let whole = value(&split_stream(Responses, wire.as_bytes(), false));
    assert_eq!(events.last().unwrap()["response"], whole);
    assert_eq!(whole["model"], "p/real");
    assert_eq!(whole["output"][0]["summary"][0]["text"], "想");
    assert_eq!(whole["output"][1]["content"][0]["text"], "你好🪶!");
    assert_eq!(whole["output"][1]["phase"], "final_answer");
    assert_eq!(whole["usage"]["total_tokens"], 16);
    assert_eq!(whole["usage"]["input_tokens_details"]["cached_tokens"], 3);
    assert_eq!(
        whole["usage"]["output_tokens_details"]["reasoning_tokens"],
        2
    );
}

#[test]
fn every_responses_split_preserves_usage_and_incomplete_status() {
    let wire=[frame(json!({"type":"response.reasoning_text.delta","delta":"想"})),
        frame(json!({"type":"response.output_text.delta","delta":"🌠"})),
        frame(json!({"type":"response.incomplete","response":{"status":"incomplete","incomplete_details":{"reason":"max_output_tokens"},"output":[{"type":"message","content":[{"text":"🌠"}]}],"usage":{"input_tokens":100,"output_tokens":9,"input_tokens_details":{"cached_tokens":45,"cache_write_tokens":20},"output_tokens_details":{"reasoning_tokens":3}}}}))].concat();
    let sse = split_stream(Chat, &wire, true);
    assert!(sse.ends_with(END));
    let parts = data(&sse);
    assert_eq!(
        parts[parts.len() - 2]["choices"][0]["finish_reason"],
        "length"
    );
    let c = value(&split_stream(Chat, &wire, false));
    assert_eq!(
        c["choices"][0]["message"],
        json!({"role":"assistant","content":"🌠","reasoning_content":"想"})
    );
    assert_eq!(c["usage"], parts.last().unwrap()["usage"]);
    assert_eq!(c["usage"]["total_tokens"], 109);
    assert_eq!(
        c["usage"]["prompt_tokens_details"],
        json!({"cached_tokens":45,"cache_write_tokens":20})
    );
    assert_eq!(
        c["usage"]["completion_tokens_details"]["reasoning_tokens"],
        3
    );
}

#[test]
fn translated_chat_opens_once_before_visible_text() {
    let wire = [
        frame(json!({"type":"response.output_text.delta","delta":"先到🪶"})),
        frame(json!({"type":"response.output_text.delta","delta":"再见"})),
        COMPLETED.to_vec(),
    ]
    .concat();
    let sse = split_stream(Chat, &wire, true);
    let parts = data(&sse);
    assert_eq!(
        parts[0]["choices"][0]["delta"],
        json!({"role":"assistant","content":""})
    );
    let text: Vec<_> = parts
        .iter()
        .filter_map(|p| p["choices"][0]["delta"]["content"].as_str())
        .collect();
    assert_eq!(text, ["", "先到🪶", "再见"]);
    assert_eq!(text.concat(), "先到🪶再见");
    assert!(sse.ends_with(END));
}

#[test]
fn interleaved_responses_arguments_commit_the_fuller_snapshot_once() {
    let mut t = codec(Chat, true);
    let mut fragments = [String::new(), String::new()];
    let mut ids = Vec::new();
    for id in ["a", "b"] {
        let out=t.push(&frame(json!({"type":"response.output_item.added","item":{"type":"function_call","id":id,"call_id":format!("call_{id}"),"name":"run"}}))).unwrap();
        let parts = data(&out);
        if id == "a" {
            assert_eq!(
                parts[0]["choices"][0]["delta"],
                json!({"role":"assistant","content":""})
            );
            assert_eq!(parts.len(), 2);
        } else {
            assert_eq!(parts.len(), 1);
        }
        ids.push(parts.last().unwrap()["choices"][0]["delta"]["tool_calls"][0]["id"].clone());
    }
    assert_eq!(ids, vec![json!("call_a"), json!("call_b")]);
    for (id, delta) in [
        ("a", r#"{"cmd":"a}"#),
        ("b", r#"{"b":"#),
        ("a", r#"\"]{","n":[1,{}]"#),
        ("b", "1}"),
        ("a", "}"),
    ] {
        let out = t
            .push(&frame(
                json!({"type":"response.function_call_arguments.delta","item_id":id,"delta":delta}),
            ))
            .unwrap();
        if delta.ends_with('}') && !delta.starts_with('{') {
            assert!(out.is_empty());
            continue;
        }
        let rows = data(&out);
        let call = &rows[0]["choices"][0]["delta"]["tool_calls"][0];
        assert_eq!(call["function"]["arguments"], delta);
        fragments[call["index"].as_u64().unwrap() as usize].push_str(delta);
    }
    for (i, id, full) in [
        (1, "b", r#"{"b":1}"#),
        (0, "a", r#"{"cmd":"a}\"]{","n":[1,{}],"more":true}"#),
    ] {
        let mut out=t.push(&frame(json!({"type":"response.function_call_arguments.done","item_id":id,"arguments":full}))).unwrap();
        out.extend(t.push(&frame(json!({"type":"response.output_item.done","item":{"id":id,"type":"function_call","arguments":full}}))).unwrap());
        let parts = data(&out);
        assert_eq!(parts.len(), 1);
        let c = &parts[0]["choices"][0]["delta"]["tool_calls"][0];
        assert_eq!(c["index"], i);
        fragments[i].push_str(c["function"]["arguments"].as_str().unwrap());
        assert_eq!(fragments[i], full);
    }
    let end = data(&t.push(COMPLETED).unwrap());
    assert_eq!(end[0]["choices"][0]["finish_reason"], "tool_calls");
}

#[test]
fn clean_chat_eof_and_failure_after_a_delta_are_distinct() {
    for (client, partial, bad) in [
        (
            Responses,
            json!({"choices":[{"delta":{"content":"part"},"finish_reason":"stop"}]}),
            json!({"error":{"message":"bad"}}),
        ),
        (
            Chat,
            json!({"type":"response.output_text.delta","delta":"part"}),
            json!({"type":"response.failed"}),
        ),
    ] {
        let mut t = codec(client, true);
        let good = frame(partial);
        let first = t.push(&good).unwrap();
        assert!(!first.is_empty());
        // Chat providers can close cleanly without [DONE]. Responses
        // providers must report a protocol terminal, even on clean EOF.
        let mut tail = Vec::new();
        let end = t.read(None, &mut tail);
        if client == Responses {
            end.unwrap();
            assert_eq!(data(&tail).last().unwrap()["type"], "response.completed");
        } else {
            assert_eq!(end, Err(Error::Interrupted));
            assert!(tail.is_empty());
        }
        let wire = [good, frame(bad)].concat();
        for at in 0..=wire.len() {
            let mut t = codec(client, true);
            let mut out = Vec::new();
            let result = t
                .read(Some(&wire[..at]), &mut out)
                .and_then(|_| t.read(Some(&wire[at..]), &mut out));
            assert!(matches!(result, Err(Error::Failed(_))));
            assert_eq!(out, first, "cut at {at}");
            assert!(!t.complete());
        }
    }
    assert_eq!(codec(Chat, false).push(END), Err(Error::Interrupted));
    // Unknown SSE payloads are ignorable. Whole JSON must still validate.
    assert!(
        codec(Chat, false)
            .push(b"data: not-json\n\n")
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        codec(Responses, false).whole(br#"{"choices":[]}"#),
        Err(Error::Invalid)
    );
}

#[test]
fn native_first_delta_keeps_empty_error_placeholders() {
    for error in [
        Value::Null,
        json!(false),
        json!(""),
        json!({}),
        json!({"message":"","type":"","code":null}),
    ] {
        let chat = frame(json!({"error":error,"choices":[{"delta":{"content":"ok"}}]}));
        let mut out = Vec::new();
        Reply::new("m", true).read(Some(&chat), &mut out).unwrap();
        assert_eq!(out, chat);
        let response =
            frame(json!({"type":"response.output_text.delta","error":error,"delta":"ok"}));
        assert_eq!(Native::new("m").push(&response).unwrap(), response);
    }
}

#[test]
fn explicit_failures_override_empty_error_placeholders() {
    for mut failure in [
        json!({"type":"error"}),
        json!({"type":"response.failed"}),
        json!({"type":"response.cancelled"}),
        json!({"status":"failed"}),
        json!({"status":"cancelled"}),
        json!({"response":{"status":"failed","error":{}}}),
        json!({"response":{"status":"cancelled","error":false}}),
    ] {
        for empty in [
            None,
            Some(Value::Null),
            Some(json!({"message":"","code":null})),
        ] {
            if let Some(empty) = empty {
                failure["error"] = empty;
            }
            let expected = Error::Failed(Box::new(failure.clone()));
            assert_eq!(
                codec(Chat, true).push(&frame(failure.clone())).unwrap_err(),
                expected
            );
            assert_eq!(
                Native::new("m")
                    .whole(failure.to_string().as_bytes())
                    .unwrap_err(),
                expected
            );
            assert_eq!(
                Reply::new("m", false)
                    .checked_whole(failure.to_string().as_bytes())
                    .unwrap_err(),
                expected
            );
        }
    }
    let detail = json!({"message":"","code":"insufficient_quota"});
    let wrapped = json!({"error":false,"response":{"error":detail}});
    assert_eq!(
        codec(Chat, true).push(&frame(wrapped)),
        Err(Error::Failed(Box::new(detail)))
    );
}

#[test]
fn native_chat_large_replies_allow_complete_empty_error_fields() {
    let text = "x".repeat(90_000);
    let raw = format!(
        r#"{{"error":{{"message":"","type":"","code":null}},"choices":[{{"delta":{{"content":"{text}"}}}}]}}"#
    );
    Reply::check_prefix(&raw.as_bytes()[..64 * 1024]).unwrap();
    let wire = format!("data: {raw}\n\ndata: [DONE]\n\n");
    let mut out = Vec::new();
    let mut reply = Reply::new("m", true);
    for chunk in wire.as_bytes().chunks(1000) {
        reply.read(Some(chunk), &mut out).unwrap();
    }
    assert_eq!(out, wire.as_bytes());
    assert!(reply.complete());
}

#[test]
fn buffered_chat_arguments_default_only_when_empty() {
    let output = ["", "  ", "{\"n\":1.50}"].into_iter().enumerate().map(|(i, args)| {
        json!({"type":"function_call","name":"now","call_id":format!("c{i}"),"arguments":args})
    }).collect::<Vec<_>>();
    let response = json!({"output":output,"status":"completed"});
    let reply = value(
        &codec(Chat, false)
            .whole(response.to_string().as_bytes())
            .unwrap(),
    );
    let calls = &reply["choices"][0]["message"]["tool_calls"];
    assert_eq!(calls[0]["function"]["arguments"], "{}");
    assert_eq!(calls[1]["function"]["arguments"], "{}");
    assert_eq!(calls[2]["function"]["arguments"], "{\"n\":1.50}");
}

#[test]
fn whole_json_and_streaming_fallback_agree_on_calls_and_phases() {
    let source = json!({"id":"from","choices":[{"message":{"content":"checking","tool_calls":[{"id":"x","function":{"name":null}},{"id":"a","function":{"name":"run","arguments":"{}"}}]},"finish_reason":"stop"}]});
    let mut reply = codec(Responses, true);
    let events = data(&reply.whole(&serde_json::to_vec(&source).unwrap()).unwrap());
    let r = &events.last().unwrap()["response"];
    assert_eq!(r["output"].as_array().unwrap().len(), 2);
    assert_eq!(r["output"][0]["phase"], "commentary");
    assert_eq!(r["output"][1]["name"], "run");
    assert_eq!(r["output"][1]["call_id"], "a");
    let c = value(
        &codec(Chat, false)
            .whole(&serde_json::to_vec(r).unwrap())
            .unwrap(),
    );
    assert_eq!(c["choices"][0]["finish_reason"], "tool_calls");
    assert_eq!(
        c["choices"][0]["message"]["tool_calls"][0]["function"]["arguments"],
        "{}"
    );
}

#[test]
fn native_chat_mends_split_reused_indexes_names_and_finish() {
    let mut r = Reply::new("real", true);
    let mut all = Vec::new();
    for (i, id, name, args) in [
        (1, "a", "read", "{"),
        (1, "", "", "}"),
        (1, "b", "ls", "{"),
        (1, "rotated", "", "}"),
        (2, "c", "cat", "{}"),
    ] {
        let line = frame(
            json!({"choices":[{"delta":{"reasoning_content":"","tool_calls":[{"id":id,"index":i,"function":{"name":name,"arguments":args}}]},"finish_reason":""}]}),
        );
        for b in &line {
            all.extend(r.push(std::slice::from_ref(b)));
        }
    }
    all.extend(r.push(&frame(
        json!({"choices":[{"delta":{},"finish_reason":"stop"}]}),
    )));
    let events = data(&all);
    for (i, idx) in [0, 0, 1, 1, 2].into_iter().enumerate() {
        let c = &events[i]["choices"][0];
        assert_eq!(c["finish_reason"], Value::Null);
        assert!(c["delta"].get("reasoning_content").is_none());
        assert_eq!(c["delta"]["tool_calls"][0]["index"], idx);
        assert_ne!(c["delta"]["tool_calls"][0]["function"]["name"], "");
    }
    assert_eq!(events[5]["choices"][0]["finish_reason"], "tool_calls");
    let mut broken = Reply::new("real", true);
    let dropped=data(&broken.push(&frame(json!({"choices":[{"delta":{"tool_calls":[{"function":{"name":null}}]},"finish_reason":"tool_calls"}]}))));
    assert_eq!(dropped[0]["choices"][0]["finish_reason"], "stop");
    assert!(
        dropped[0]["choices"][0]["delta"]
            .get("tool_calls")
            .is_none()
    );
}

#[test]
fn chat_whole_usage_and_missing_ids_are_repaired_without_touching_normal_bytes() {
    let mut r = Reply::new("real", false);
    let c=value(&r.whole(br#"{"choices":[{"message":{"tool_calls":[{"function":{"name":"read","arguments":"{}"}}]},"finish_reason":"stop"}],"usage":{"prompt_tokens":2,"cache_read_input_tokens":10,"cache_creation_input_tokens":3,"total_tokens":7}}"#));
    assert!(c["choices"][0]["message"]["tool_calls"][0]["id"].is_string());
    assert_eq!(c["choices"][0]["finish_reason"], "tool_calls");
    assert_eq!(c["usage"]["prompt_tokens"], 15);
    assert_eq!(c["usage"]["total_tokens"], 20);
    assert_eq!(
        c["usage"]["prompt_tokens_details"],
        json!({"cached_tokens":10,"cache_write_tokens":3})
    );
    let raw=br#"{ "usage":{"prompt_tokens":10,"prompt_tokens_details":{"cached_tokens":5}}, "vendor":1.50 }"#;
    assert_eq!(Reply::new("real", false).whole(raw), raw);
}

#[test]
fn native_parts_and_empty_calls_do_not_cross_choices() {
    let mut t = Reply::new("m", true);
    let frames = [
        json!({"choices":[
            {"index":1,"delta":{"content":[{"type":"thinking","thinking":"one"},{"type":"text","text":"two"}],"tool_calls":[]}},
            {"index":2,"delta":{"tool_calls":[{"index":9,"function":{"name":"read"}}]}}
        ]}),
        json!({"choices":[
            {"index":2,"delta":{"tool_calls":[{"index":9,"function":{"name":null,"arguments":"{}"}}]},"finish_reason":"length"},
            {"index":1,"delta":{},"finish_reason":"stop"}
        ]}),
    ];
    let head = data(&t.push(&frame(frames[0].clone())));
    let choices = &head[0]["choices"];
    assert_eq!(
        choices[0]["delta"],
        json!({"content":"two","reasoning_content":"one"})
    );
    assert_eq!(choices[1]["delta"]["tool_calls"][0]["index"], 0);
    assert!(choices[1]["delta"]["tool_calls"][0]["id"].is_string());
    let tail = data(&t.push(&frame(frames[1].clone())));
    let choices = &tail[0]["choices"];
    assert!(
        choices[0]["delta"]["tool_calls"][0]["function"]
            .get("name")
            .is_none()
    );
    assert_eq!(choices[0]["finish_reason"], "length");
    assert_eq!(choices[1]["finish_reason"], "stop");
}

#[test]
fn usage_and_role_before_a_choice_do_not_steal_its_call() {
    let mut t = codec(Responses, false);
    for chunk in [
        json!({"usage":{"prompt_tokens":9}}),
        json!({"choices":[{"delta":{"role":"assistant"}}]}),
        json!({"choices":[{"index":"2","delta":{"tool_calls":[{"id":"a","index":0,"function":{"name":"run","arguments":"{"}}]}}]}),
        json!({"choices":[{"index":0,"delta":{"content":"wrong"}},{"index":2.0,"delta":{"tool_calls":[{"index":0,"id":"a","function":{"arguments":"}"}}]}}]}),
        json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}],"usage":{"completion_tokens":2}}),
    ] {
        assert!(t.push(&frame(chunk)).unwrap().is_empty());
    }
    let r = value(&t.push(END).unwrap());
    assert_eq!(r["output"].as_array().unwrap().len(), 1);
    assert_eq!(r["output"][0]["call_id"], "a");
    assert_eq!(r["output"][0]["arguments"], "{}");
    assert_eq!(r["usage"]["total_tokens"], 11);
}

#[test]
fn native_responses_only_patches_outer_models_and_absent_phases() {
    let raw=br#"{"model":"real","status":"completed","output":[{"type":"message","role":"assistant"},{"type":"function_call","model":"nested"},{"type":"message","phase":"given"},{"type":"message"}],"usage":{"input_tokens":12345678901234567890}}"#;
    let n = Native::new("client");
    let v = value(&n.whole(raw).unwrap());
    assert_eq!(v["model"], "client");
    assert_eq!(v["output"][0]["phase"], "commentary");
    assert_eq!(v["output"][1]["model"], "nested");
    assert_eq!(v["output"][2]["phase"], "given");
    assert_eq!(v["output"][3]["phase"], "final_answer");
    assert_eq!(v["usage"]["input_tokens"], 12345678901234567890u64);
    let bytes=[frame(json!({"type":"response.output_item.done","item":{"type":"message","role":"assistant"}})),frame(json!({"type":"response.output_item.added","item":{"type":"function_call"}})),frame(json!({"type":"response.completed","response":{"model":"real","status":"completed","output":[]}}))].concat();
    let mut n = Native::new("client");
    let mut out = Vec::new();
    for b in bytes {
        out.extend(n.push(&[b]).unwrap());
    }
    let events = data(&out);
    assert_eq!(events[0]["item"]["phase"], "commentary");
    assert_eq!(events[2]["response"]["model"], "client");
    assert!(n.complete());
}
