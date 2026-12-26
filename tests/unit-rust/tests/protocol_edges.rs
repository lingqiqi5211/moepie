//! Edge cases that span request parsing, tool aliases and reply events.
use moepie_protocol::reply::ReplyMeta;
use moepie_protocol::{
    Protocol::{Chat, Responses},
    chat::{Reply, Request},
    reply::Translation,
    request,
};
use serde_json::{Value, json};

fn events(bytes: &[u8]) -> Vec<Value> {
    std::str::from_utf8(bytes)
        .unwrap()
        .lines()
        .filter_map(|s| s.strip_prefix("data: "))
        .map(|s| serde_json::from_str(s).unwrap())
        .collect()
}

fn delta(d: Value) -> Vec<u8> {
    format!("data: {}\n\n", json!({"choices":[{"delta":d}]})).into_bytes()
}

const DONE: &[u8] = b"data: [DONE]\n\n";

#[test]
fn custom_and_namespaced_tools_restore_ids_and_stream_escaped_input() {
    let ns = "seventy_characters_long_namespace_that_needs_to_be_shortened_before_chat";
    let request = json!({"input":[{"type":"custom_tool_call","name":"patch","call_id":"p","input":"a\nb"},
        {"type":"custom_tool_call_output","call_id":"p","output":"ok"},
        {"type":"function_call","name":"read","namespace":ns,"call_id":"r","arguments":"{}"},
        {"type":"function_call_output","call_id":"r","output":"done"}],
        "tools":[{"type":"custom","name":"patch","format":{"type":"grammar","syntax":"lark","definition":"start: word"}},
        {"type":"namespace","name":ns,"tools":[{"type":"function","name":"read"}]}],
        "tool_choice":{"type":"custom","name":"patch"}});
    let ir = request::parse(Responses, request.to_string().as_bytes()).unwrap();
    let sent: Value = serde_json::from_slice(&request::upstream(&ir, Chat, "m")).unwrap();
    let flat = sent["tools"][1]["function"]["name"].as_str().unwrap();
    assert_eq!(flat.len(), 64);
    assert_eq!(
        sent["messages"][2]["tool_calls"][0]["function"]["name"],
        flat
    );
    assert_eq!(
        sent["messages"][0]["tool_calls"][0]["function"]["arguments"],
        r#"{"input":"a\nb"}"#
    );
    let tool = &sent["tools"][0]["function"];
    assert_eq!(tool["parameters"]["required"], json!(["input"]));
    assert!(
        tool["description"]
            .as_str()
            .unwrap()
            .contains("start: word")
    );
    assert_eq!(sent["tool_choice"]["function"]["name"], "patch");
    let mut t = Translation::new(Responses, Chat, ReplyMeta::new("p/m", "id", 1), true)
        .with_aliases(ir.aliases);
    let first=t.push(&delta(json!({"tool_calls":[
        {"index":0,"id":"A","function":{"name":"patch","arguments":r#"{"nested":{"input":"ignore"},"input":"line"#}},
        {"index":1,"id":"B","function":{"name":flat,"arguments":"{}"}}]}))).unwrap();
    let mut rows = events(&first);
    assert!(
        rows.iter()
            .any(|e| e["type"] == "response.custom_tool_call_input.delta" && e["delta"] == "line")
    );
    for s in [r#"\"#, r#"n\uD8"#, r#"3E\uDE"#, r#"B6\""#, r#"end"}"#] {
        let bytes = t
            .push(&delta(
                json!({"tool_calls":[{"index":0,"id":"A","function":{"arguments":s}}]}),
            ))
            .unwrap();
        rows.extend(events(&bytes));
    }
    rows.extend(events(&t.push(DONE).unwrap()));
    let input: String = rows
        .iter()
        .filter(|e| e["type"] == "response.custom_tool_call_input.delta")
        .map(|e| e["delta"].as_str().unwrap())
        .collect();
    assert_eq!(input, "line\n🪶\"end");
    let items = &rows.last().unwrap()["response"]["output"];
    assert_eq!(items[0]["input"], input);
    assert_eq!(items[0]["type"], "custom_tool_call");
    assert_eq!(items[0]["call_id"], "A");
    assert_eq!(items[1]["namespace"], ns);
    assert_eq!(items[1]["name"], "read");
    assert_eq!(items[1]["arguments"], "{}");
}

#[test]
fn client_tool_search_round_trips_definitions_and_call_objects() {
    let q=json!({"model":"m","tools":[{"type":"tool_search","execution":"client","parameters":{"type":"object"}},
        {"type":"namespace","name":"box","tools":[{"name":"list","type":"function"}]}],
        "input":[{"type":"tool_search_call","arguments":{"query":"read"},"call_id":"s1"},
            {"type":"tool_search_output","call_id":"s1","tools":[{"type":"namespace","name":"box","tools":[
                {"type":"function","name":"list"},{"type":"function","name":"read"}]}]},
            {"type":"function_call","call_id":"r1","namespace":"box","name":"read","arguments":"{}"},
            {"type":"function_call_output","call_id":"r1","output":"file"}]}).to_string();
    assert_eq!(
        Request::parse(q.as_bytes()).unwrap().native("m", Responses),
        q.as_bytes()
    );
    for stream in [false, true] {
        let ir = request::parse(Responses, q.as_bytes()).unwrap();
        let c: Value = serde_json::from_slice(&request::upstream(&ir, Chat, "m")).unwrap();
        assert_eq!(c["tools"].as_array().unwrap().len(), 3);
        assert_eq!(c["tools"][0]["function"]["name"], "tool_search");
        assert_eq!(c["tools"][2]["function"]["name"], "box__read");
        assert_eq!(
            c["messages"][0]["tool_calls"][0]["function"]["arguments"],
            r#"{"query":"read"}"#
        );
        assert!(
            c["messages"][1]["content"]
                .as_str()
                .unwrap()
                .contains("box__read")
        );
        assert_eq!(
            c["messages"][2]["tool_calls"][0]["function"]["name"],
            "box__read"
        );
        let mut t = Translation::new(Responses, Chat, ReplyMeta::new("p/m", "id", 42), stream)
            .with_aliases(ir.aliases);
        let mut wire=t.push(&delta(json!({"tool_calls":[{"index":0,"id":"s2","function":{"name":"tool_search","arguments":"{\"query\":"}}]}))).unwrap();
        wire.extend(
            t.push(&delta(
                json!({"tool_calls":[{"index":0,"function":{"arguments":"\"mail\"}"}}]}),
            ))
            .unwrap(),
        );
        wire.extend(t.push(DONE).unwrap());
        let item = if stream {
            let rows = events(&wire);
            assert!(
                !rows
                    .iter()
                    .any(|r| r["type"] == "response.function_call_arguments.done")
            );
            let item = &rows
                .iter()
                .find(|r| r["type"] == "response.output_item.done")
                .unwrap()["item"];
            assert_eq!(item, &rows.last().unwrap()["response"]["output"][0]);
            item.clone()
        } else {
            serde_json::from_slice::<Value>(&wire).unwrap()["output"][0].clone()
        };
        assert_eq!(item["type"], "tool_search_call");
        assert_eq!(item["execution"], "client");
        assert!(item["id"].as_str().unwrap().starts_with("tsc_"));
        assert_eq!(item["call_id"], "s2");
        assert!(item.get("name").is_none());
        assert_eq!(item["arguments"], json!({"query":"mail"}));
    }
}

#[test]
fn initial_tool_placeholder_does_not_prefix_later_deltas() {
    let mut t = Translation::new(Chat, Responses, ReplyMeta::new("m", "id", 1), false);
    for e in [
        json!({"type":"response.output_item.added","item":{"type":"function_call","id":"a","name":"run","arguments":"{}"}}),
        json!({"type":"response.function_call_arguments.delta","item_id":"a","delta":"{\"n\":"}),
        json!({"type":"response.function_call_arguments.delta","item_id":"a","delta":"1}"}),
    ] {
        t.push(format!("data: {e}\n\n").as_bytes()).unwrap();
    }
    let v: Value = serde_json::from_slice(
        &t.push(b"data: {\"type\":\"response.completed\",\"response\":{\"output\":[]}}\n\n")
            .unwrap(),
    )
    .unwrap();
    let call = &v["choices"][0]["message"]["tool_calls"][0];
    assert_eq!(call["function"]["arguments"], r#"{"n":1}"#);
    assert!(call["id"].is_string());
}

#[test]
fn thinking_tags_cross_deltas_and_respect_markdown_and_explicit_reasoning() {
    for tag in ["think", "thought"] {
        let thought = format!("示例 `</{tag}>`\n```\n</{tag}>\n```\ncontinue");
        let content = format!(" \n<{tag}>{thought}</{tag}>\r\nvisible");
        for split in content.char_indices().map(|(i, _)| i) {
            let (a, b) = content.split_at(split);
            let mut t = Translation::new(Responses, Chat, ReplyMeta::new("p/m", "id", 1), false);
            for piece in [a, b] {
                assert!(t.push(&delta(json!({"content":piece}))).unwrap().is_empty());
            }
            let v: Value = serde_json::from_slice(&t.push(DONE).unwrap()).unwrap();
            assert_eq!(v["output"][0]["summary"][0]["text"], thought, "{split}");
            assert_eq!(v["output"][1]["content"][0]["text"], "visible");
        }
    }
    let mut t = Translation::new(Responses, Chat, ReplyMeta::new("p/m", "id", 1), true);
    let bytes = t
        .push(&delta(
            json!({"reasoning":"earlier","content":"<think>literal"}),
        ))
        .unwrap();
    assert!(
        events(&bytes)
            .iter()
            .any(|e| e["type"] == "response.output_text.delta" && e["delta"] == "<think>literal")
    );
}

#[test]
fn snapshots_only_fill_items_without_prior_deltas() {
    let a = json!({"type":"message","id":"a","content":[{"text":"first"}]});
    let b = json!({"type":"message","id":"b","content":[{"text":"second"}]});
    let c = json!({"type":"message","id":"c","content":[{"text":"third"}]});
    let mut t = Translation::new(Chat, Responses, ReplyMeta::new("p/m", "id", 1), false);
    let mut reply = Vec::new();
    for event in [
        json!({"type":"response.output_text.delta","item_id":"a","output_index":0,"delta":"first"}),
        json!({"type":"response.output_item.done","output_index":0,"item":a}),
        json!({"type":"response.output_item.done","output_index":1,"item":b}),
        json!({"type":"response.completed","response":{"status":"completed","output":[a,b,c]}}),
    ] {
        reply.extend(t.push(format!("data: {event}\n\n").as_bytes()).unwrap());
    }
    let v: Value = serde_json::from_slice(&reply).unwrap();
    assert_eq!(v["choices"][0]["message"]["content"], "firstsecondthird");
}

#[test]
fn split_batch_keeps_commentary_with_calls_and_standalone_results_after_them() {
    let raw=json!({"model":"m","input":[{"type":"function_call","name":"f","call_id":"x"},
        {"type":"reasoning","encrypted_content":"sealed"},{"type":"message","role":"assistant","content":"and this"},
        {"type":"function_call","name":"g","call_id":"y"},
        {"type":"function_call_output","call_id":"y","output":"Y"},
        {"type":"custom_tool_call_output","output":"notice"},
        {"type":"function_call_output","call_id":"x","output":"X"}]}).to_string();
    let n: Value = serde_json::from_slice(
        &Request::parse(raw.as_bytes())
            .unwrap()
            .native("m", Responses),
    )
    .unwrap();
    assert_eq!(n["input"][0]["encrypted_content"], "sealed");
    assert_eq!(n["input"][1]["content"], "and this");
    assert_eq!(n["input"][2]["call_id"], "x");
    let ir = request::parse(Responses, raw.as_bytes()).unwrap();
    let c: Value = serde_json::from_slice(&request::upstream(&ir, Chat, "m")).unwrap();
    let m = &c["messages"];
    assert_eq!(m[0]["content"], "and this");
    assert_eq!(m[0]["tool_calls"].as_array().unwrap().len(), 2);
    assert_eq!(m[1]["content"], "X");
    assert_eq!(m[2]["content"], "Y");
    assert_eq!(m[3], json!({"role":"user","content":"notice"}));
}

#[test]
fn native_chat_end_waits_for_the_record_separator() {
    for marker in [
        "data: [DONE]\n\n",
        "data: [DONE]\r\n\r\n",
        "data:[DONE]\n\n",
        "data:[DONE]\r\n\r\n",
    ] {
        let mut reply = Reply::new("m", true);
        let mut wire = Vec::new();
        for byte in marker.bytes() {
            assert!(!reply.complete());
            wire.extend(reply.push(&[byte]));
        }
        assert!(reply.complete());
        assert_eq!(wire, marker.as_bytes());
    }
}

#[test]
fn non_image_attachments_are_described_without_forwarding_inline_data() {
    let raw = json!({"messages":[{"role":"user","content":[{"type":"file","file":{"filename":"file.pdf","file_data":"AQ=="}},
        {"type":"input_audio","input_audio":{"format":"mpeg","data":"AQ=="}},
        {"type":"file","file":{"file_id":"f1","filename":"a.txt"}}]}]});
    let ir = request::parse(Chat, raw.to_string().as_bytes()).unwrap();
    let r: Value = serde_json::from_slice(&request::upstream(&ir, Responses, "m")).unwrap();
    let p = &r["input"][0]["content"];
    assert_eq!(p[0]["text"], "[attachment application/pdf]");
    assert_eq!(p[1]["text"], "[attachment audio/mp3]");
    assert_eq!(p[2]["text"], "[attachment text/plain: f1]");
    assert!(!r.to_string().contains("AQ=="));
}
