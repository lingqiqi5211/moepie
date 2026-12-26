use moepie_protocol::reply::ReplyMeta;
use moepie_protocol::{
    Protocol::*,
    chat::Reply,
    quirks::Rules,
    reply::{Error, Messages as Blocks, Responses as Native, Translation},
};
use serde_json::{Value, json};

fn frame(v: Value) -> String {
    format!("data: {v}\n\n")
}
fn events(data: &[u8]) -> Vec<Value> {
    std::str::from_utf8(data)
        .unwrap()
        .lines()
        .filter_map(|s| s.strip_prefix("data: "))
        .filter(|s| *s != "[DONE]")
        .map(|s| serde_json::from_str(s).unwrap())
        .collect()
}
fn native(model: &str) -> Native {
    Native::new("public")
        .with_repairs(Rules::new("relay.test", "", model).repairs(Responses, b"{}"))
}
const ARGS: &str = r#"{"n":-22.000,"x":0.010,"e":4.00e-2,"s":"3.00\ra\r\nb\\r"}"#;
const FIXED: &str = r#"{"n":-22,"x":0.010,"e":4.00e-2,"s":"3.00a\r\nb\\r"}"#;
#[test]
fn arguments_ignore_quoted_numbers_and_repair_every_escape_cut() {
    for i in 0..=ARGS.len() {
        let mut r = native("p/GLM-5.3-Flash-max");
        let mut input = String::new();
        for delta in [&ARGS[..i], &ARGS[i..]] {
            input += &frame(
                json!({"type":"response.function_call_arguments.delta","item_id":"f","delta":delta}),
            );
            input += &frame(
                json!({"type":"response.function_call_arguments.delta","item_id":"g","delta":"2.0,"}),
            );
        }
        input += &frame(
            json!({"type":"response.function_call_arguments.done","item_id":"f","arguments":ARGS}),
        );
        input += &frame(
            json!({"type":"response.completed","response":{"output":[{"type":"function_call","arguments":ARGS}]}}),
        );
        let mut out = vec![];
        for b in input.as_bytes() {
            r.read(Some(std::slice::from_ref(b)), &mut out).unwrap();
        }
        let v = events(&out);
        assert_eq!(
            format!(
                "{}{}",
                v[0]["delta"].as_str().unwrap(),
                v[2]["delta"].as_str().unwrap()
            ),
            FIXED,
            "cut {i}"
        );
        assert_eq!(v[1]["delta"], "2,");
        assert_eq!(v[3]["delta"], "2,");
        assert_eq!(v[4]["arguments"], FIXED);
        assert_eq!(v[5]["response"]["output"][0]["arguments"], FIXED);
    }
}
#[test]
fn custom_and_unrelated_data_remain_distinct() {
    let mut r = native("glm-5.3-flash");
    let line =
        "data: { \"type\":\"response.output_text.delta\",\"delta\":\"arguments 2.0\\r\" }\n\n";
    assert_eq!(r.push(line.as_bytes()).unwrap(), line.as_bytes());
    let data=["a\r","\nb\r","c 2.0"].map(|delta|frame(json!({"type":"response.custom_tool_call_input.delta","output_index":1,"delta":delta}))).concat();
    let v = events(&r.push(data.as_bytes()).unwrap());
    assert_eq!(
        v.iter()
            .map(|e| e["delta"].as_str().unwrap())
            .collect::<String>(),
        "a\r\nbc 2.0"
    );
    let other = native("glm-5.4-flash");
    let raw = json!({"output":[{"type":"function_call","arguments":ARGS}]}).to_string();
    let result: Value = serde_json::from_slice(&other.whole(raw.as_bytes()).unwrap()).unwrap();
    assert_eq!(
        result["output"][0]["arguments"],
        ARGS.replace("-22.000", "-22")
    );
}
#[test]
fn tool_arguments_cross_chat_messages_and_translated_responses() {
    let rules = Rules::new("relay.test", "", "glm-5.3-flash");
    let call = json!({"id":"a","function":{"name":"run","arguments":ARGS}});
    let whole = json!({"choices":[{"message":{"tool_calls":[call]}}]}).to_string();
    let mut c = Reply::new("m", false).with_repairs(rules.repairs(Chat, b"{}"));
    let native: Value =
        serde_json::from_slice(&c.checked_whole(whole.as_bytes()).unwrap()).unwrap();
    assert_eq!(
        native["choices"][0]["message"]["tool_calls"][0]["function"]["arguments"],
        FIXED
    );
    let mut t = Translation::new(Responses, Chat, ReplyMeta::new("m", "id", 0), false)
        .with_repairs(rules.repairs(Chat, b"{}"));
    let made: Value = serde_json::from_slice(&t.whole(whole.as_bytes()).unwrap()).unwrap();
    assert_eq!(made["output"][0]["arguments"], FIXED);
    let mut m = Blocks::new("m").with_repairs(rules.repairs(Messages, b"{}"));
    let msg = format!(r#"{{"content":[{{"type":"tool_use","input":{ARGS}}}]}}"#);
    assert_eq!(
        String::from_utf8(m.whole(msg.as_bytes()).unwrap()).unwrap(),
        msg.replace(ARGS, FIXED)
    );
    let mut out = vec![];
    for s in ARGS.chars() {
        m.read(Some(frame(json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":s.to_string()}})).as_bytes()),&mut out).unwrap();
    }
    assert_eq!(
        events(&out)
            .iter()
            .map(|e| e["delta"]["partial_json"].as_str().unwrap())
            .collect::<String>(),
        FIXED
    );
}
#[test]
fn namespaces_depend_on_the_offer_and_keep_existing_seals() {
    let q=br#"{"tools":[{"type":"namespace","name":"team","tools":[{"type":"function","name":"ask"}]}],"input":[{"name":"tell","namespace":"earlier"}]}"#;
    let item = json!({"type":"function_call","name":"ask","namespace":"team","arguments":r#"{"z":"gAAAAAabc=","a":"gAAAAA_-==","q":"gAAAAA/","text":"clear"}"#});
    let mut sealed = item.clone();
    sealed["encrypted_function_args"] = json!(["given"]);
    let raw=json!({"output":[item,sealed,{"type":"function_call","name":"earlier__tell"},{"type":"function_call","name":"team__unknown"},{"type":"function_call","name":"team__ask"}]}).to_string();
    for host in [
        "api.openai.com",
        "tenant.openai.azure.com",
        "chatgpt.com",
        "relay.test",
    ] {
        let mut r = Native::new("m").with_repairs(Rules::new(host, "", "m").repairs(Responses, q));
        let out = r.whole(raw.as_bytes()).unwrap();
        if host != "relay.test" {
            assert_eq!(out, raw.as_bytes());
            continue;
        }
        let v: Value = serde_json::from_slice(&out).unwrap();
        let items = &v["output"];
        assert_eq!(items[0]["encrypted_function_args"], json!(["a", "z"]));
        assert_eq!(items[1], sealed);
        assert_eq!(items[2]["namespace"], "earlier");
        assert_eq!(items[3]["name"], "team__unknown");
        assert_eq!(items[4]["name"], "ask");
        assert_eq!(items[4]["namespace"], "team");
        assert_eq!(items[4]["encrypted_function_args"], json!([]));
        let added = frame(
            json!({"type":"response.output_item.added","item":{"type":"function_call","name":"ask","namespace":"team","arguments":""}}),
        );
        assert!(
            events(&r.push(added.as_bytes()).unwrap())[0]["item"]
                .get("encrypted_function_args")
                .is_none()
        );
        let done = frame(json!({"type":"response.output_item.done","item":item}));
        assert_eq!(
            events(&r.push(done.as_bytes()).unwrap())[0]["item"],
            items[0]
        );
    }
}
#[test]
fn foreign_reasoning_is_read_once_as_summary() {
    let item = json!({"type":"reasoning","id":"reason","content":[{"type":"reasoning_text","text":"words"}],"encrypted_content":"foreign","summary":[{"text":"repeat"}]});
    let mut r = native("m");
    let data = frame(json!({"type":"response.output_item.done","item":item}))
        + &frame(json!({"type":"response.completed","response":{"output":[item]}}));
    let v = events(&r.push(data.as_bytes()).unwrap());
    let want = json!({"id":"reason","type":"reasoning","status":"completed","summary":[{"type":"summary_text","text":"words"}]});
    assert_eq!(v[0]["item"], want);
    assert_eq!(v[1]["response"]["output"][0], want);
}
#[test]
fn chat_arguments_keep_pairs_across_deltas() {
    for cut in 0..=ARGS.len() {
        let rules = Rules::new("relay.test", "", "p/GLM-5.3-Flash");
        let mut r = Reply::new("m", true).with_repairs(rules.repairs(Chat, b"{}"));
        let start = json!({"index":0,"id":"c","function":{"name":"run","arguments":&ARGS[..cut]}});
        let end = json!({"index":0,"function":{"arguments":&ARGS[cut..]}});
        let mut out = vec![];
        for call in [start, end] {
            let data = frame(json!({"choices":[{"index":0,"delta":{"tool_calls":[call]}}]}));
            for b in data.as_bytes() {
                r.read(Some(std::slice::from_ref(b)), &mut out).unwrap();
            }
        }
        let args: String = events(&out)
            .iter()
            .map(|v| {
                v["choices"][0]["delta"]["tool_calls"][0]["function"]["arguments"]
                    .as_str()
                    .unwrap()
            })
            .collect();
        assert_eq!(args, FIXED, "cut {cut}");
    }
}

#[test]
fn translated_and_whole_reasoning_emit_a_single_summary() {
    let foreign = json!({"output":[{"id":"r","type":"reasoning","content":[{"type":"reasoning_text","text":"once"}],"encrypted_content":"foreign"}]});
    let raw = native("m").whole(foreign.to_string().as_bytes()).unwrap();
    let chat = json!({"choices":[{"message":{"reasoning_content":"once","content":"answer"},"finish_reason":"stop"}]});
    let translated = Translation::new(Responses, Chat, ReplyMeta::new("m", "id", 0), false)
        .whole(chat.to_string().as_bytes())
        .unwrap();
    for data in [raw, translated] {
        let reply: Value = serde_json::from_slice(&data).unwrap();
        let item = &reply["output"][0];
        assert_eq!(item["type"], "reasoning");
        assert!(item.get("content").is_none());
        assert_eq!(
            item["summary"],
            json!([{"type":"summary_text","text":"once"}])
        );
        assert_eq!(reply.to_string().matches("once").count(), 1);
    }
}

#[test]
fn gemini_chat_only_fills_a_lost_stop_after_final_usage() {
    let bare = frame(json!({"choices":[{"delta":{"content":"hi"}}]}));
    let usage = frame(json!({"choices":[],"usage":{"prompt_tokens":1}}));
    let done = "data: [DONE]\n\n";
    for host in [
        "localhost",
        "relay.test",
        "generativelanguage.googleapis.com",
    ] {
        let rules = Rules::new(host, "", "gemini-3");
        for tail in ["", done] {
            for (body, good) in [
                (bare.clone(), false),
                (bare.clone() + &usage, true),
                (usage.clone() + &bare, false),
            ] {
                let input = body + tail;
                let mut r = Reply::new("m", true).with_repairs(rules.repairs(Chat, b"{}"));
                let mut out = vec![];
                let result = input
                    .as_bytes()
                    .chunks(1)
                    .try_for_each(|b| r.read(Some(b), &mut out))
                    .and_then(|_| r.read(None, &mut out));
                let mut t = Translation::new(Messages, Chat, ReplyMeta::new("m", "id", 0), false)
                    .with_repairs(rules.repairs(Chat, b"{}"));
                let mut translated = vec![];
                let other = t
                    .read(Some(input.as_bytes()), &mut translated)
                    .and_then(|_| t.read(None, &mut translated));
                if host == "relay.test" {
                    assert_eq!(out, input.as_bytes());
                    assert!(other.is_ok());
                } else if good {
                    assert!(result.is_ok());
                    assert_eq!(
                        events(&out).last().unwrap()["choices"][0]["finish_reason"],
                        "stop"
                    );
                    assert_eq!(String::from_utf8(out).unwrap().matches("[DONE]").count(), 1);
                    assert!(other.is_ok());
                } else {
                    assert_eq!(result, Err(Error::Interrupted));
                    assert_eq!(other, Err(Error::Interrupted));
                }
            }
        }
    }
}
