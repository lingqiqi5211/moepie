use moepie_protocol::{Protocol, reply::Written, textcalls::Names};
use serde_json::{Value, json};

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
            assert_eq!(send(&mut r, &start, false), start);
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
