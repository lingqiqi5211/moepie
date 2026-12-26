use moepie_protocol::reply::ReplyMeta;
use moepie_protocol::{Protocol, reply::Written, textcalls::Names};
use serde_json::{Value, json};

#[path = "written_replies/boundaries.rs"]
mod boundaries;

fn relay(p: Protocol) -> Written {
    Written::new(p, Names::new(["run"]), "turn").unwrap()
}

fn frame(v: &Value) -> String {
    format!("data: {v}\n\n")
}

fn rows(raw: &str) -> Vec<Value> {
    raw.lines()
        .filter_map(|s| s.strip_prefix("data: "))
        .map(|s| serde_json::from_str(s).unwrap())
        .collect()
}

fn send(r: &mut Written, s: &str, end: bool) -> String {
    let mut bytes = s.as_bytes().to_vec();
    r.filter(&mut bytes, end).unwrap();
    String::from_utf8(bytes).unwrap()
}

fn delta(p: Protocol, text: &str) -> String {
    let v = match p {
        Protocol::Chat => json!({"choices":[{"index":0,"delta":{"content":text}}]}),
        Protocol::Responses => {
            json!({"type":"response.output_text.delta","output_index":0,"content_index":0,"item_id":"m","delta":text})
        }
        Protocol::Messages => {
            json!({"type":"content_block_delta","index":2,"delta":{"type":"text_delta","text":text}})
        }
        Protocol::Gemini => json!({"candidates":[{"index":1,"content":{"parts":[{"text":text}]}}]}),
    };
    format!("data:  {v} \n\n")
}

#[test]
fn ordinary_records_are_immediate_and_only_the_suspect_suffix_waits() {
    for p in [
        Protocol::Chat,
        Protocol::Responses,
        Protocol::Messages,
        Protocol::Gemini,
    ] {
        assert!(Written::new(p, Names::default(), "turn").is_none());
        let mut r = relay(p);
        if p == Protocol::Messages {
            let start = frame(
                &json!({"type":"content_block_start","index":2,"content_block":{"type":"text","text":""}}),
            );
            assert!(send(&mut r, &start, false).is_empty());
            let text = delta(p, "opening");
            assert_eq!(send(&mut r, &text, false), format!("{start}{text}"));
        }
        for text in [
            "a first 🪶",
            "and another chunk\n",
            "```xml\n",
            "<tool_call>run</tool_call>",
            "\n```\n",
        ] {
            let raw = delta(p, text);
            assert_eq!(send(&mut r, &raw, false), raw, "{p:?}");
        }
        let early = send(&mut r, &delta(p, "prefix<tool"), false);
        assert!(
            early.contains("prefix") && !early.contains("<tool"),
            "{early}"
        );
        let late = send(&mut r, &delta(p, "tip>"), false);
        assert!(late.contains("<tooltip>"), "{late}");
        let wait = send(&mut r, &delta(p, "<tool_call>run"), false);
        assert!(!wait.contains("<tool_call>"), "{wait}");
        let tail = send(&mut r, "", true);
        assert!(tail.contains("<tool_call>run"), "{p:?} {tail}");
        assert!(send(&mut r, "", true).is_empty());
    }
}

#[test]
fn long_chat_arguments_cross_the_wire_prefix_without_losing_a_byte() {
    let arg = "书".repeat(25_000);
    let text = format!(
        r#"before<tool_call>{{"name":"run","arguments":{{"z":1.50,"a":"{arg}"}}}}</tool_call>"#
    );
    let data = delta(Protocol::Chat, &text);
    let finish = frame(&json!({"choices":[{"delta":{},"finish_reason":"stop"}]}));
    let mut reference = relay(Protocol::Chat);
    let expected = send(&mut reference, &format!("{data}{finish}"), true);
    assert!(expected.contains("tool_calls") && expected.contains(&arg));
    let mut r = relay(Protocol::Chat);
    let mut output = vec![];
    for part in data.as_bytes().chunks(65536) {
        let mut bytes = part.to_vec();
        r.filter(&mut bytes, false).unwrap();
        output.extend(bytes);
    }
    output.extend_from_slice(send(&mut r, &finish, true).as_bytes());
    assert!(expected.as_bytes() == output);
    let mut r = relay(Protocol::Chat);
    let plain = delta(Protocol::Chat, &"x".repeat(75000));
    for part in plain.as_bytes().chunks(65536) {
        let mut bytes = part.to_vec();
        r.filter(&mut bytes, false).unwrap();
        assert!(bytes == part);
    }
    let cut = delta(Protocol::Chat, "hi<tool");
    let last = send(&mut r, cut.trim_end(), true);
    assert_eq!(rows(&last).len(), 2);
    assert!(last.contains("\n\ndata:") && last.contains("<tool"));
}

#[test]
fn chat_previews_distinguish_comparisons_and_markup_from_partial_tags() {
    for sample in ["a < b", "<strong>hi</strong>", r"1 \u003e 0", "<tooltip>"] {
        assert!(!Written::possible(sample.as_bytes()), "{sample}");
        let mut r = relay(Protocol::Chat);
        let data = delta(Protocol::Chat, &format!("{sample}{}", "x".repeat(75000)));
        let mut prefix = data.as_bytes()[..65536].to_vec();
        r.filter(&mut prefix, false).unwrap();
        assert!(prefix == data.as_bytes()[..65536]);
    }
    for tag in [
        r"\u003ctool_call>",
        r"\u003Cinvoke",
        r"<tool_\u0063all>",
        "<｜DSML｜invoke",
        "<tool_call>",
    ] {
        for cut in 1..=tag.len() {
            assert!(Written::possible(&tag.as_bytes()[..cut]), "{tag} at {cut}");
        }
    }
}

#[test]
fn native_chat_keeps_real_calls_and_drops_only_wrapper_debris() {
    let call =
        json!({"id":"call_up","type":"function","function":{"name":"native","arguments":"{}"}});
    let block = "<tool_call>run</tool_call>";
    let close = "\n</｜｜DSML｜｜ calls>";
    for (text, want) in [(block, block), ("<｜｜DSML｜｜tool_calls>", "")] {
        let mut r = relay(Protocol::Chat);
        let mut out = send(&mut r, &delta(Protocol::Chat, text), false);
        out += &send(
            &mut r,
            &frame(&json!({"choices":[{"delta":{"tool_calls":[call]}}]})),
            false,
        );
        for c in close.chars() {
            out += &send(&mut r, &delta(Protocol::Chat, &c.to_string()), false);
        }
        out += &send(
            &mut r,
            &frame(&json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}]})),
            true,
        );
        let frames = rows(&out);
        assert_eq!(
            frames
                .iter()
                .filter_map(|v| v["choices"][0]["delta"]["content"].as_str())
                .collect::<String>(),
            want
        );
        assert_eq!(
            frames
                .iter()
                .filter_map(|v| v["choices"][0]["delta"]["tool_calls"].get(0))
                .collect::<Vec<_>>(),
            vec![&call]
        );
        assert!(!out.contains("DSML"));
    }
    let mut r = relay(Protocol::Chat);
    let msg = json!({"content":format!("Running.{close}"),"tool_calls":[call]});
    let data = json!({"choices":[{"message":msg,"finish_reason":"tool_calls"}]}).to_string();
    let v: Value = serde_json::from_slice(&r.whole(data.into_bytes()).unwrap()).unwrap();
    assert_eq!(v["choices"][0]["message"]["content"], "Running.");
    assert_eq!(v["choices"][0]["message"]["tool_calls"][0], call);
}

#[test]
fn responses_keep_done_snapshots_and_sequence_numbers_in_sync() {
    let close = "</｜DSML｜function_calls>";
    let call = r#"<invoke name="run"><parameter name="v">1.50</parameter></invoke>"#;
    for (s, native, want, n) in [
        (close, true, "", 1),
        (close, false, "", 0),
        (call, false, "", 1),
        (call, true, call, 1),
        ("<tool_call>{", false, "<tool_call>{", 0),
        ("", false, "", 0),
    ] {
        let text = format!("hi{s}");
        let part = json!({"type":"output_text","text":text});
        let msg = json!({"type":"message","id":"m","content":[part]});
        let tool = json!({"type":"function_call","id":"n","name":"real","arguments":"{}"});
        let mut frames = vec![
            json!({"type":"response.output_text.delta","item_id":"m","delta":text,"output_index":0,"content_index":0}),
            json!({"type":"response.output_text.done","text":text}),
            json!({"type":"response.content_part.done","part":part}),
            json!({"type":"response.output_item.done","output_index":0,"item":msg}),
        ];
        let mut items = vec![msg];
        if native {
            items.push(tool.clone());
            frames.push(json!({"type":"response.output_item.done","output_index":1,"item":tool}));
        }
        let response = json!({"status":"completed","output":items});
        frames.push(json!({"type":"response.completed","response":response}));
        let mut r = relay(Protocol::Responses);
        let mut out = String::new();
        for (i, e) in frames.iter_mut().enumerate() {
            e["sequence_number"] = i.into();
            out += &send(&mut r, &frame(e), false);
        }
        let events = rows(&out);
        for pair in events.windows(2) {
            assert!(
                pair[0]["sequence_number"].as_u64().unwrap()
                    < pair[1]["sequence_number"].as_u64().unwrap(),
                "{out}"
            );
        }
        let want = format!("hi{want}");
        let event = |kind: &str| events.iter().find(|e| e["type"] == kind).unwrap();
        assert_eq!(
            events
                .iter()
                .filter_map(|e| e["delta"]
                    .as_str()
                    .filter(|_| e["type"] == "response.output_text.delta"))
                .collect::<String>(),
            want
        );
        assert_eq!(event("response.output_text.done")["text"], want);
        assert_eq!(event("response.content_part.done")["part"]["text"], want);
        let output = &event("response.completed")["response"]["output"];
        assert_eq!(output[0]["content"][0]["text"], want);
        assert_eq!(output.as_array().unwrap().len(), n + 1);
        for e in events
            .iter()
            .filter(|e| e["type"] == "response.output_item.done")
        {
            assert_eq!(
                output[e["output_index"].as_u64().unwrap() as usize],
                e["item"]
            );
        }
        if !native && n == 1 {
            assert_eq!(output[1]["arguments"], r#"{"v":1.50}"#);
        }
        let bytes = relay(Protocol::Responses)
            .whole(response.to_string().into_bytes())
            .unwrap();
        let whole: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(whole["output"][0], output[0]);
        assert_eq!(whole["output"].as_array().unwrap().len(), n + 1);
    }
}

#[test]
fn responses_without_item_done_reserve_existing_output_indices() {
    let text = "hi<tool_call>run</tool_call>";
    let msg = json!({"type":"message","id":"m","content":[{"type":"output_text","text":text}]});
    let completed =
        json!({"type":"response.completed","response":{"status":"completed","output":[msg]}});
    let mut r = relay(Protocol::Responses);
    let mut out = send(&mut r, &delta(Protocol::Responses, text), false);
    out += &send(&mut r, &frame(&completed), true);
    let events = rows(&out);
    let output = &events.last().unwrap()["response"]["output"];
    assert_eq!(output[0]["content"][0]["text"], "hi");
    assert_eq!(output[1]["name"], "run");
    let done = events
        .iter()
        .find(|e| e["type"] == "response.output_item.done")
        .unwrap();
    assert_eq!(done["output_index"], 1);
    assert_eq!(done["item"], output[1]);
}

fn delimiter_cases(call: &str) -> Vec<String> {
    let cut = r#"<invoke name="run"><parameter name="key">4"#;
    vec![
        cut.to_string(),
        format!("{cut}</invoke>"),
        format!("{cut}</parameter>"),
        format!("{call}\n{cut}"),
        format!("<function_calls>{call}"),
        format!("<function_calls>{call}</tool_calls>"),
        cut.replace('<', "<｜DSML｜"),
        r#"<tool_call>{"name":"run","arguments":{}}"#.into(),
        r#"<tool_call>{"name":"run"><parameter name="key">4</tool_call>"#.into(),
        "<tool_call>run<arg_key>key</arg_key><arg_value>4</arg_value>".into(),
        "<tool_call>run".into(),
        call.into(),
    ]
}

#[test]
fn cutoff_requires_complete_delimiters_in_native_and_translated_replies() {
    use Protocol::*;
    use moepie_protocol::reply::Translation;
    let call = r#"<invoke name="run"><parameter name="key">42</parameter></invoke>"#;
    for text in delimiter_cases(call) {
        for (p, reason, filter) in [
            (Chat, "length", false),
            (Chat, "content_filter", true),
            (Messages, "max_tokens", false),
            (Messages, "refusal", true),
            (Gemini, "MAX_TOKENS", false),
            (Gemini, "SAFETY", true),
            (Responses, "incomplete", false),
        ] {
            let part = json!({"type":"output_text","text":text});
            let v = match p {
                Chat => json!({"choices":[{"message":{"content":text},"finish_reason":reason}]}),
                Messages => json!({"content":[{"type":"text","text":text}],"stop_reason":reason}),
                Gemini => {
                    json!({"candidates":[{"content":{"parts":[{"text":text}]},"finishReason":reason}]})
                }
                Responses => {
                    json!({"status":reason,"output":[{"id":"m","type":"message","content":[part]}]})
                }
            };
            let input = v.to_string().into_bytes();
            let whole = relay(p).whole(input.clone()).unwrap();
            let mut r = relay(p);
            let mut out = String::new();
            if p == Messages {
                out += &send(
                    &mut r,
                    &frame(
                        &json!({"type":"content_block_start","content_block":{"type":"text","text":""},"index":2}),
                    ),
                    false,
                );
            }
            for piece in text.as_str().split_inclusive('>') {
                out += &send(&mut r, &delta(p, piece), false);
            }
            let end = match p {
                Chat => json!({"choices":[{"delta":{},"finish_reason":reason}]}),
                Messages => json!({"type":"message_delta","delta":{"stop_reason":reason}}),
                Gemini => json!({"candidates":[{"index":1,"finishReason":reason}]}),
                Responses => json!({"type":"response.incomplete","response":v}),
            };
            out += &send(&mut r, &frame(&end), true);
            let mut t = Translation::new(Chat, p, ReplyMeta::new("m", "turn", 0), false)
                .with_tools(Names::new(["run"]), "turn");
            let translated: Value = serde_json::from_slice(&t.whole(&input).unwrap()).unwrap();
            let choice = &translated["choices"][0];
            if text == call {
                assert!(out.contains(r#""name":"run""#), "{out}");
                assert!(
                    String::from_utf8(whole)
                        .unwrap()
                        .contains(r#""name":"run""#)
                );
                assert_eq!(
                    choice["message"]["tool_calls"][0]["function"]["arguments"],
                    r#"{"key":42}"#
                );
            } else {
                assert_eq!(serde_json::from_slice::<Value>(&whole).unwrap(), v, "{p:?}");
                assert_eq!(choice["message"]["content"], text, "{choice}");
                assert_eq!(
                    choice["finish_reason"],
                    if filter { "content_filter" } else { "length" }
                );
                assert!(
                    !out.contains(r#""name":"run""#) && out.contains(reason),
                    "{out}"
                );
                let events = rows(&out);
                let received: String = events
                    .iter()
                    .filter_map(|e| match p {
                        Chat => e["choices"][0]["delta"]["content"].as_str(),
                        Responses => e["delta"].as_str(),
                        Messages => e["delta"]["text"].as_str(),
                        Gemini => e["candidates"][0]["content"]["parts"][0]["text"].as_str(),
                    })
                    .collect();
                assert_eq!(received, text, "{out}");
            }
        }
    }
}

#[test]
fn an_unoffered_example_does_not_disable_cleanup_after_a_real_call() {
    let example = r#"示例：<invoke name="other"></invoke>"#;
    let real = json!({"index":0,"id":"native","function":{"name":"run","arguments":"{}"}});
    let mut r = relay(Protocol::Chat);
    let mut out = send(&mut r, &delta(Protocol::Chat, example), false);
    out += &send(
        &mut r,
        &frame(&json!({"choices":[{"delta":{"tool_calls":[real]}}]})),
        false,
    );
    out += &send(&mut r, &delta(Protocol::Chat, "\n</｜DSML｜ calls>"), false);
    out += &send(
        &mut r,
        &frame(&json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}]})),
        true,
    );
    let events = rows(&out);
    assert_eq!(
        events
            .iter()
            .filter_map(|e| e["choices"][0]["delta"]["content"].as_str())
            .collect::<String>(),
        example
    );
    assert_eq!(events[1]["choices"][0]["delta"]["tool_calls"][0], real);
}

#[test]
fn native_responses_drop_the_same_suffix_from_every_snapshot() {
    let native = json!({"type":"function_call","id":"fc","name":"run","arguments":"{}"});
    for lead in ["hi", ""] {
        let text = format!("{lead}\n</｜DSML｜calls>");
        let part = json!({"type":"output_text","text":text});
        let item = json!({"id":"m","type":"message","content":[part]});
        let done = json!({"type":"response.completed","response":{"status":"completed","output":[native,item]}});
        for (cut, _) in text.char_indices() {
            let mut r = relay(Protocol::Responses);
            let mut raw =
                frame(&json!({"type":"response.output_item.added","output_index":0,"item":native}));
            for s in [&text[..cut], &text[cut..]] {
                raw += &frame(
                    &json!({"type":"response.output_text.delta","item_id":"m","output_index":1,"delta":s}),
                );
            }
            raw += &frame(&json!({"type":"response.output_text.done","text":text}));
            raw += &frame(&json!({"type":"response.content_part.done","part":part}));
            raw +=
                &frame(&json!({"type":"response.output_item.done","item":item,"output_index":1}));
            raw += &frame(&done);
            let events = rows(&send(&mut r, &raw, true));
            let visible = events
                .iter()
                .filter_map(|e| e["delta"].as_str())
                .collect::<String>();
            assert_eq!(visible, lead, "{cut}");
            let tail = &events[events.len() - 4..];
            assert_eq!(tail[0]["text"], lead);
            assert_eq!(tail[1]["part"]["text"], lead);
            assert_eq!(tail[2]["item"]["content"][0]["text"], lead);
            assert_eq!(tail[3]["response"]["output"][1], tail[2]["item"]);
        }
    }
}

#[test]
fn nothing_follows_a_native_chat_call_for_spaces_or_a_dsml_close() {
    use Protocol::*;
    use moepie_protocol::reply::Translation;
    let call = json!({"index":0,"type":"function","id":"call_n","function":{"name":"run","arguments":"{}"}});
    for debris in ["\n", "\n \n", "\n</｜｜DSML｜｜ calls>"] {
        let mut raw = frame(
            &json!({"choices":[{"index":0,"delta":{"role":"assistant","tool_calls":[call]}}]}),
        );
        for c in debris.chars() {
            raw += &delta(Chat, &c.to_string());
        }
        raw += &frame(&json!({"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}));
        raw += "data: [DONE]\n\n";
        let out = send(&mut relay(Chat), &raw, true);
        let events = rows(&out.replace("data: [DONE]", ""));
        assert_eq!(events.len(), 2, "{out}");
        assert_eq!(events[0]["choices"][0]["delta"]["tool_calls"][0], call);
        for client in [Responses, Messages, Gemini] {
            let mut t = Translation::new(client, Chat, ReplyMeta::new("m", "turn", 0), true)
                .with_tools(Names::new(["run"]), "turn");
            let out = String::from_utf8(t.push(raw.as_bytes()).unwrap()).unwrap();
            let events = rows(&out);
            assert!(t.complete() && out.contains("run"), "{out}");
            match client {
                Responses => assert_eq!(
                    events
                        .iter()
                        .filter(|e| e["type"] == "response.output_item.added")
                        .map(|e| &e["item"]["type"])
                        .collect::<Vec<_>>(),
                    vec!["function_call"]
                ),
                Messages => assert_eq!(
                    events
                        .iter()
                        .filter(|e| e["type"] == "content_block_start")
                        .map(|e| &e["content_block"]["type"])
                        .collect::<Vec<_>>(),
                    vec!["tool_use"]
                ),
                Gemini => assert!(!out.contains(r#""text":"#), "{out}"),
                _ => unreachable!(),
            }
        }
    }
}

#[test]
fn messages_reuse_the_unopened_text_index_and_pair_block_events() {
    let call = r#"<invoke name="run"><parameter name="q">abc</parameter></invoke>"#;
    let other = call.replace("run", "unoffered");
    for (s, visible, calls) in [
        (call.to_owned(), "", 1),
        (format!("{call}\n*Result: ok*\n{call}"), "", 1),
        (format!("\n{call}"), "\n", 1),
        (format!("lead{call}{call}"), "lead", 2),
        (other.clone(), other.as_str(), 0),
    ] {
        for (cut, _) in s.char_indices() {
            let mut r = relay(Protocol::Messages);
            let mut out = send(
                &mut r,
                &frame(
                    &json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
                ),
                false,
            );
            for piece in [&s[..cut], &s[cut..]] {
                out += &send(
                    &mut r,
                    &frame(
                        &json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":piece}}),
                    ),
                    false,
                );
            }
            out += &send(
                &mut r,
                &frame(&json!({"type":"content_block_stop","index":0})),
                false,
            );
            out += &send(
                &mut r,
                &frame(&json!({"type":"message_delta","delta":{"stop_reason":"end_turn"}})),
                true,
            );
            let events = rows(&out);
            let (mut open, mut next, mut text, mut args) = (None, 0, String::new(), Vec::new());
            for e in &events {
                let i = e["index"].as_u64();
                match e["type"].as_str().unwrap() {
                    "content_block_start" => {
                        assert_eq!(open, None);
                        assert_eq!(i, Some(next));
                        open = i;
                        next += 1;
                        if e["content_block"]["type"] == "tool_use" {
                            assert_eq!(e["content_block"]["name"], "run");
                        }
                    }
                    "content_block_delta" => {
                        assert_eq!(open, i);
                        if let Some(part) = e["delta"]["text"].as_str() {
                            text += part;
                        } else {
                            args.push(e["delta"]["partial_json"].as_str().unwrap());
                        }
                    }
                    "content_block_stop" => {
                        assert_eq!(open.take(), i);
                    }
                    "message_delta" => assert_eq!(
                        e["delta"]["stop_reason"],
                        if calls > 0 { "tool_use" } else { "end_turn" }
                    ),
                    _ => panic!("{e}"),
                }
            }
            assert!(open.is_none());
            assert_eq!(next, calls as u64 + u64::from(!visible.is_empty()), "{out}");
            assert_eq!(args, vec![r#"{"q":"abc"}"#; calls]);
            assert_eq!(text, visible);
        }
    }
}

#[test]
fn responses_scan_each_text_independently_and_only_convert_the_last_marker() {
    let first = json!({"type":"output_text","text":"<tool_call>run</tool_call>"});
    for (tail, convert) in [
        ("a ` b", true),
        (r#"<invoke name="other"></invoke>"#, false),
    ] {
        for separate in [false, true] {
            let last = json!({"type":"output_text","text":tail});
            let items = if separate {
                json!([{"type":"message","content":[first]},{"type":"message","content":[last]}])
            } else {
                json!([{"type":"message","content":[first,last]}])
            };
            let v = json!({"status":"completed","output":items});
            let bytes = relay(Protocol::Responses)
                .whole(v.to_string().into_bytes())
                .unwrap();
            let result: Value = serde_json::from_slice(&bytes).unwrap();
            if convert {
                assert_eq!(result["output"][0]["content"][0]["text"], "");
                assert_eq!(
                    result["output"].as_array().unwrap().last().unwrap()["name"],
                    "run"
                );
                assert!(result.to_string().contains(tail));
            } else {
                assert_eq!(v, result);
            }
        }
    }
}

#[test]
fn dsml_arguments_reach_messages_with_their_original_types() {
    use moepie_protocol::reply::Translation;
    let raw = delta(
        Protocol::Chat,
        r#"Running it.<｜DSML｜function_calls><｜DSML｜invoke name="run"><｜DSML｜parameter name="command" string="true">ls -la</｜DSML｜parameter>"#,
    ) + &delta(
        Protocol::Chat,
        r#"<｜DSML｜parameter name="timeout" string="false">30</｜DSML｜parameter></｜DSML｜invoke></｜DSML｜function_calls>"#,
    ) + &frame(&json!({"choices":[{"delta":{},"finish_reason":"stop"}]}))
        + "data: [DONE]\n\n";
    for stream in [false, true] {
        let mut t = Translation::new(
            Protocol::Messages,
            Protocol::Chat,
            ReplyMeta::new("m", "turn", 0),
            stream,
        )
        .with_tools(Names::new(["run"]), "turn");
        let out = String::from_utf8(t.push(raw.as_bytes()).unwrap()).unwrap();
        assert!(
            out.contains("Running it.")
                && !out.contains("DSML")
                && out.contains(r#""stop_reason":"tool_use""#),
            "{out}"
        );
        let input: Value = if stream {
            let args: String = rows(&out)
                .iter()
                .filter_map(|v| v["delta"]["partial_json"].as_str())
                .collect();
            serde_json::from_str(&args).unwrap()
        } else {
            serde_json::from_str::<Value>(&out).unwrap()["content"][1]["input"].clone()
        };
        assert_eq!(input, json!({"command":"ls -la","timeout":30}));
    }
}

#[test]
fn whole_chat_distinguishes_wrapper_debris_native_calls_and_broken_bodies() {
    let native =
        json!({"type":"function","id":"call_9","function":{"name":"run","arguments":"{}"}});
    let written = "<tool_call>run</tool_call>";
    for (content, tools, want, finish) in [
        (
            "<tool_call>\n</｜DSML｜parameter>\n</｜DSML｜invoke>\n</",
            json!([]),
            "",
            "stop",
        ),
        (written, json!([native]), written, "tool_calls"),
    ] {
        let v = json!({"id":"c1","choices":[{"message":{"content":content,"tool_calls":tools},"finish_reason":finish}],"usage":{"total_tokens":5}});
        let raw = relay(Protocol::Chat)
            .whole(v.to_string().into_bytes())
            .unwrap();
        let mut expected = v;
        expected["choices"][0]["message"]["content"] = want.into();
        assert_eq!(serde_json::from_slice::<Value>(&raw).unwrap(), expected);
    }
    for raw in [
        "",
        r#"{"choices":[{"message":{"content":"<tool_call>run</tool_call>"}"#,
    ] {
        assert_eq!(
            relay(Protocol::Chat)
                .whole(raw.as_bytes().to_vec())
                .unwrap(),
            raw.as_bytes()
        );
    }
}

#[test]
fn unoffered_glm_and_invoke_stay_visible_and_invented_results_do_not() {
    let glm = "<tool_call>other<arg_key>path</arg_key><arg_value>/</arg_value></tool_call>";
    let plain = r#"Write it as <invoke name="other"><parameter name="p">/</parameter></invoke>, then stop."#;
    let call = r#"<invoke name="run"><parameter name="q">x</parameter></invoke>"#;
    let invented = format!("lead{call}\n*Result: done*\n{call}");
    let mut chat = relay(Protocol::Chat);
    let raw = delta(Protocol::Chat, glm)
        + &frame(&json!({"choices":[{"delta":{},"finish_reason":"stop"}]}));
    assert_eq!(send(&mut chat, &raw, true), raw);
    let mut t = moepie_protocol::reply::Translation::new(
        Protocol::Responses,
        Protocol::Chat,
        ReplyMeta::new("m", "t", 0),
        true,
    )
    .with_tools(Names::new(["run"]), "t");
    let translated =
        String::from_utf8(t.push((raw + "data: [DONE]\n\n").as_bytes()).unwrap()).unwrap();
    assert!(translated.contains(glm) && !translated.contains("function_call"));
    for (s, visible, count) in [(glm, glm, 1), (plain, plain, 1), (&invented, "lead", 2)] {
        let mut r = relay(Protocol::Responses);
        let item = json!({"id":"m","type":"message","content":[{"type":"output_text","text":s}]});
        let mut out = String::new();
        for c in s.chars() {
            out += &send(&mut r, &delta(Protocol::Responses, &c.to_string()), false);
        }
        out += &send(
            &mut r,
            &frame(&json!({"type":"response.output_item.done","output_index":0,"item":item})),
            false,
        );
        out += &send(
            &mut r,
            &frame(
                &json!({"type":"response.completed","response":{"status":"completed","output":[item]}}),
            ),
            true,
        );
        let events = rows(&out);
        assert_eq!(
            events
                .iter()
                .filter(|v| v["type"] == "response.output_text.delta")
                .filter_map(|v| v["delta"].as_str())
                .collect::<String>(),
            visible
        );
        let final_items = events.last().unwrap()["response"]["output"]
            .as_array()
            .unwrap();
        assert_eq!(final_items.len(), count);
        assert_eq!(final_items[0]["content"][0]["text"], visible);
        if count == 2 {
            assert_eq!(final_items[1]["arguments"], r#"{"q":"x"}"#);
            assert!(!out.contains("Result"));
        }
        for e in events
            .iter()
            .filter(|e| e["type"] == "response.output_item.done")
        {
            assert_eq!(
                e["item"],
                final_items[e["output_index"].as_u64().unwrap() as usize]
            );
        }
    }
}

#[test]
fn messages_and_gemini_preserve_written_argument_bytes_and_thinking() {
    let args = r#"{"z":1.50, "a":12345678901234567890123}"#;
    let s = format!(r#"<tool_call>{{"name":"run","arguments":{args}}}</tool_call>"#);
    let thought = json!({"text":s,"thought":true,"thoughtSignature":"fixture"});
    let m = json!({"content":[{"type":"thinking","thinking":s},{"type":"text","text":s}],"stop_reason":"end_turn"});
    let g =
        json!({"candidates":[{"content":{"parts":[thought,{"text":s}]},"finishReason":"STOP"}]});
    for (p, v) in [(Protocol::Messages, m), (Protocol::Gemini, g)] {
        let bytes = relay(p).whole(v.to_string().into_bytes()).unwrap();
        let raw = String::from_utf8(bytes).unwrap();
        assert!(raw.contains(args), "{raw}");
        let v: Value = serde_json::from_str(&raw).unwrap();
        if p == Protocol::Gemini {
            let parts = &v["candidates"][0]["content"]["parts"];
            assert_eq!(parts[0], thought);
            assert_eq!(parts[1]["functionCall"]["name"], "run");
        } else {
            assert_eq!(v["content"][0]["thinking"], s);
            assert_eq!(v["content"][1]["type"], "tool_use");
        }
    }
}
