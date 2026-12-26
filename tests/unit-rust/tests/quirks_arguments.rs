use moepie_protocol::reply::ReplyMeta;
use moepie_protocol::{
    Protocol,
    Protocol::{Chat, Gemini, Messages, Responses},
    quirks::Rules,
    reply::{Responses as Native, Translation},
};
use serde_json::{Value, json};

#[test]
fn translated_call_flushes_a_literal_backslash_but_discards_a_lone_cr() {
    let rules = Rules::new("relay.test", "", "glm-5.3-flash");
    for (tail, expected) in [("\\", "\\"), ("\\r", "")] {
        let mut reply = Translation::new(Responses, Chat, ReplyMeta::new("m", "id", 0), true)
            .with_repairs(rules.repairs(Chat, b"{}"));
        let call = json!({"index":0,"id":"c","function":{"name":"run","arguments":format!("{{\"a\":\"x{tail}")}});
        let frame =
            json!({"choices":[{"delta":{"tool_calls":[call]},"finish_reason":"tool_calls"}]});
        let input = format!("data: {frame}\n\ndata: [DONE]\n\n");
        let out = String::from_utf8(reply.push(input.as_bytes()).unwrap()).unwrap();
        let args: String = out
            .lines()
            .filter_map(|l| l.strip_prefix("data: "))
            .map(|l| serde_json::from_str::<Value>(l).unwrap())
            .filter(|v| v["type"] == "response.function_call_arguments.delta")
            .map(|v| v["delta"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(args, format!("{{\"a\":\"x{expected}"));
    }
}

#[test]
fn translated_calls_preserve_real_crlf_and_fix_whole_numbers_across_wires() {
    let rules = Rules::new("relay.test", "", "glm-5.3-flash");
    let raw = r#"{"line":"x\ry\r\nz","limit":8.0}"#;
    let args: Value = serde_json::from_str(raw).unwrap();
    let g = json!({"candidates":[{"content":{"parts":[{"functionCall":{"name":"run","args":args}}]},"finishReason":"STOP"}]});
    let m = json!({"type":"message","content":[{"type":"tool_use","id":"c","name":"run","input":args}],"stop_reason":"tool_use"});
    let r = json!({"output":[{"type":"function_call","call_id":"c","name":"run","arguments":raw}]});
    let c = json!({"choices":[{"message":{"tool_calls":[{"id":"c","function":{"name":"run","arguments":raw}}]},"finish_reason":"tool_calls"}]});
    for (wire, data) in [(Gemini, g), (Messages, m), (Responses, r), (Chat, c)] {
        for client in [Chat, Responses, Messages, Gemini] {
            if client == wire {
                continue;
            }
            let mut reply = Translation::new(client, wire, ReplyMeta::new("m", "id", 0), false)
                .with_repairs(rules.repairs(wire, b"{}"));
            let bytes = reply.whole(data.to_string().as_bytes()).unwrap();
            let v: Value = serde_json::from_slice(&bytes).unwrap();
            let input: Value = match client {
                Chat => serde_json::from_str(
                    v["choices"][0]["message"]["tool_calls"][0]["function"]["arguments"]
                        .as_str()
                        .unwrap(),
                )
                .unwrap(),
                Responses => {
                    serde_json::from_str(v["output"][0]["arguments"].as_str().unwrap()).unwrap()
                }
                Messages => v["content"][0]["input"].clone(),
                Gemini => v["candidates"][0]["content"]["parts"][0]["functionCall"]["args"].clone(),
            };
            assert_eq!(
                input,
                json!({"line":"xy\r\nz","limit":8}),
                "{wire:?} {client:?}"
            );
        }
    }
}

#[test]
fn native_parallel_calls_repair_escapes_by_client_index() {
    let rules = Rules::new("relay.test", "", "glm-5.3-flash");
    for repeated in [false, true] {
        let mut input = String::new();
        for (id, name, args) in [
            ("c1", "a", "{\"p\":\"字\\"),
            ("c2", "b", r#"{"n":2.0}"#),
            ("c1", "", r#"ry","n":3.0}"#),
        ] {
            let mut call = json!({"id":id,"function":{"name":name,"arguments":args}});
            if repeated {
                call["index"] = 0.into();
            }
            let frame = json!({"choices":[{"index":0,"delta":{"tool_calls":[call]}}]});
            input.push_str(&format!("data: {frame}\n\n"));
        }
        input.push_str("data: [DONE]\n\n");
        for cut in 0..=input.len() {
            let mut r = moepie_protocol::chat::Reply::new("m", true)
                .with_repairs(rules.repairs(Chat, b"{}"));
            let mut bytes = Vec::new();
            for chunk in [&input.as_bytes()[..cut], &input.as_bytes()[cut..]] {
                r.read(Some(chunk), &mut bytes).unwrap();
            }
            let mut args = [String::new(), String::new()];
            for v in frames(&bytes) {
                let call = &v["choices"][0]["delta"]["tool_calls"][0];
                let i = call["index"].as_u64().unwrap() as usize;
                assert_eq!(call["id"], ["c1", "c2"][i]);
                args[i].push_str(call["function"]["arguments"].as_str().unwrap());
            }
            assert_eq!(args, [r#"{"p":"字y","n":3}"#, r#"{"n":2}"#]);
            assert!(bytes.ends_with(b"data: [DONE]\n\n"));
        }
    }
}

fn frames(bytes: &[u8]) -> impl Iterator<Item = Value> + '_ {
    std::str::from_utf8(bytes)
        .unwrap()
        .lines()
        .filter_map(|s| s.strip_prefix("data: "))
        .filter(|s| *s != "[DONE]")
        .map(|s| serde_json::from_str(s).unwrap())
}

fn translated_stream(client: Protocol, wire: Protocol, input: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let rules = Rules::new("relay.test", "", "glm-5.3-flash");
    let mut reply = Translation::new(client, wire, ReplyMeta::new("m", "id", 0), true)
        .with_repairs(rules.repairs(wire, b"{}"));
    for byte in input.as_bytes() {
        reply
            .read(Some(std::slice::from_ref(byte)), &mut out)
            .unwrap();
    }
    reply.read(None, &mut out).unwrap();
    assert!(reply.complete());
    out
}

fn stream_args(client: Protocol, bytes: &[u8]) -> Value {
    let mut args = String::new();
    for v in frames(bytes) {
        let field = match client {
            Chat => &v["choices"][0]["delta"]["tool_calls"][0]["function"]["arguments"],
            Messages => &v["delta"]["partial_json"],
            Responses if v["type"] == "response.function_call_arguments.delta" => &v["delta"],
            Gemini => {
                let call = &v["candidates"][0]["content"]["parts"][0]["functionCall"];
                if !call.is_null() {
                    assert_eq!(call["name"], "run");
                    return call["args"].clone();
                }
                continue;
            }
            _ => continue,
        };
        if let Some(delta) = field.as_str() {
            args.push_str(delta);
        }
    }
    serde_json::from_str(&args).unwrap_or_else(|_| panic!("{client:?} arguments: {args:?}"))
}

fn call_stream(wire: Protocol) -> String {
    let raw = r#"{"line":"字\ry\r\nz","limit":8.0}"#;
    let mut frames = match wire {
        Chat => vec![
            json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c","function":{"name":"run"}}]}}]}),
        ],
        Messages => vec![
            json!({"type":"message_start","message":{"id":"m"}}),
            json!({"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"c","name":"run","input":{}}}),
        ],
        Responses => vec![
            json!({"type":"response.output_item.added","output_index":0,"item":{"id":"i","type":"function_call","call_id":"c","name":"run","arguments":""}}),
        ],
        Gemini => {
            let args: Value = serde_json::from_str(raw).unwrap();
            let frame = json!({"candidates":[{"content":{"parts":[{"functionCall":{"name":"run","args":args}}]},"finishReason":"STOP"}]});
            return format!("data: {frame}\n\n");
        }
    };
    for c in raw.chars() {
        frames.push(match wire {
            Chat => json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":c}}]}}]}),
            Messages => json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":c}}),
            Responses => json!({"type":"response.function_call_arguments.delta","output_index":0,"item_id":"i","delta":c}),
            Gemini => unreachable!(),
        });
    }
    match wire {
        Chat => frames.push(json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}]})),
        Responses => {
            frames.push(json!({"type":"response.completed","response":{"status":"completed"}}))
        }
        Messages => frames.extend([
            json!({"type":"content_block_stop","index":0}),
            json!({"type":"message_delta","delta":{"stop_reason":"tool_use"}}),
            json!({"type":"message_stop"}),
        ]),
        Gemini => unreachable!(),
    }
    frames.iter().map(|v| format!("data: {v}\n\n")).collect()
}

#[test]
fn streamed_arguments_survive_all_twelve_translations() {
    for wire in [Chat, Responses, Messages, Gemini] {
        let input = call_stream(wire);
        for client in [Chat, Responses, Messages, Gemini] {
            if wire == client {
                continue;
            }
            let bytes = translated_stream(client, wire, &input);
            assert_eq!(
                stream_args(client, &bytes),
                json!({"line":"字y\r\nz","limit":8}),
                "{wire:?} -> {client:?}"
            );
        }
    }
}

#[test]
fn first_escape_is_sent_before_the_next_messages_block() {
    let mut input = String::new();
    for (index, args) in [(0, "{\"a\":\"x\\"), (1, r#"{"n":2.0}"#)] {
        let call = json!({"index":index,"id":format!("c{index}"),"function":{"name":"run","arguments":args}});
        let frame = json!({"choices":[{"delta":{"tool_calls":[call]}}]});
        input.push_str(&format!("data: {frame}\n\n"));
    }
    input.push_str("data: [DONE]\n\n");
    let output = translated_stream(Messages, Chat, &input);
    let mut args = [String::new(), String::new()];
    let mut starts = 0;
    for v in frames(&output) {
        if v["type"] == "content_block_start" {
            if starts == 1 {
                assert_eq!(args[0], "{\"a\":\"x\\");
            }
            assert_eq!(v["content_block"]["id"], format!("c{starts}"));
            starts += 1;
        } else if let Some(s) = v["delta"]["partial_json"].as_str() {
            let index = v["index"].as_u64().unwrap() as usize;
            assert_eq!(index + 1, starts);
            args[index].push_str(s);
        }
    }
    assert_eq!(starts, 2);
    assert_eq!(args[1], r#"{"n":2}"#);
}

#[test]
fn gemini_wrapped_calls_repair_arguments_in_json_and_sse() {
    let rules = Rules::new("relay.test", "", "glm-5.3-flash");
    let raw = r#"{"response":{"candidates":[{"content":{"parts":[{"functionCall":{"name":"run","args":{"n":8.0,"line":"x\ry"}}}]},"finishReason":"STOP"}]}}"#;
    let fixed = r#"{"n":8,"line":"xy"}"#;
    let mut reply = Translation::new(Responses, Gemini, ReplyMeta::new("m", "id", 0), false)
        .with_repairs(rules.repairs(Gemini, b"{}"));
    let value: Value = serde_json::from_slice(&reply.whole(raw.as_bytes()).unwrap()).unwrap();
    assert_eq!(value["output"][0]["arguments"], fixed);
    let output = translated_stream(Responses, Gemini, &format!("data: {raw}\n\n"));
    assert_eq!(stream_args(Responses, &output), json!({"n":8,"line":"xy"}));
}

#[test]
fn large_responses_line_keeps_one_record_and_edits_only_the_call() {
    let rules = Rules::new("relay.test", "", "glm-5.3-flash");
    let mut reply = Native::new("m").with_repairs(rules.repairs(Responses, b"{}"));
    let padding = "z".repeat(24 << 20);
    let raw = r#"{"line":"x\ry","limit":8.0}"#;
    let item = json!({"type":"function_call","name":"tool_search","arguments":raw});
    let v = json!({"type":"response.completed","response":{"output":[item],"extra":padding}});
    let frame = format!("data: {v}\n\n");
    let mut out = vec![];
    for chunk in frame.as_bytes().chunks(32 << 10) {
        reply.read(Some(chunk), &mut out).unwrap();
    }
    let out = std::str::from_utf8(&out).unwrap();
    assert_eq!(out.lines().count(), 2);
    let fixed: Value = serde_json::from_str(out.strip_prefix("data: ").unwrap()).unwrap();
    assert!(fixed["response"]["extra"] == padding);
    assert_eq!(
        fixed["response"]["output"][0]["arguments"],
        r#"{"line":"xy","limit":8}"#
    );
}
