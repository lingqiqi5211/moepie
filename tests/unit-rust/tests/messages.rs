//! Messages history, native wire edits, and conversion in both directions.
use moepie_protocol::{
    Protocol::{self, Chat, Messages, Responses},
    chat,
    ir::Content,
    request,
};
use serde_json::{Value, json};

const EXACT: &str = r#"{"n":12345678901234567890123,"z":1.50,"a":1}"#;
fn read(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes).unwrap()
}
fn encode(from: Protocol, to: Protocol, v: &Value, model: &str) -> Value {
    read(&request::upstream(
        &request::parse(from, v.to_string().as_bytes()).unwrap(),
        to,
        model,
    ))
}

#[test]
fn native_repairs_preserve_raw_blocks_and_pair_before_user_text() {
    let source=r#"{ "model":"claude-5", "unknown":1.50, "messages":[{"role":"assistant","content":[{"type":"tool_use","id":"mp_abc","name":"a","input":INPUT},{"type":"thinking","signature":"x\u003d","thinking":"","future":1e9},{"type":"tool_use","id":"b","name":"b","input":{}},{"type":"text","text":"after"}]},{"role":"user","content":[{"type":"text","text":"continue"},{"type":"tool_result","tool_use_id":"b","content":"done"},{"type":"tool_result","tool_use_id":"b","content":"repeat"}]}] }"#.replace("INPUT",EXACT);
    let req = chat::Request::parse(source.as_bytes()).unwrap();
    let repaired = req.native("claude-5", Messages);
    assert_eq!(repaired, req.count_body("claude-5"));
    let s = std::str::from_utf8(&repaired).unwrap();
    for raw in [
        EXACT,
        r#""signature":"x\u003d""#,
        r#""future":1e9"#,
        r#""unknown":1.50"#,
    ] {
        assert!(s.contains(raw));
    }
    let v = read(&repaired);
    let a = &v["messages"][0]["content"];
    assert_eq!(a[0]["text"], "after");
    assert_eq!(a[1]["id"], "mp_abc");
    assert_eq!(a[2]["type"], "thinking");
    let r = &v["messages"][1]["content"];
    assert_eq!(r[0]["content"], "done");
    assert_eq!(r[1]["is_error"], true);
    assert_eq!(r[1]["tool_use_id"], "mp_abc");
    assert_eq!(r[2]["text"], "continue");
    assert!(!s.contains("repeat"));
    assert_eq!(
        chat::Request::parse(&repaired)
            .unwrap()
            .native("claude-5", Messages),
        repaired
    );
}

#[test]
fn argument_lexemes_round_trip_through_history() {
    let input=r#"{"messages":[{"role":"assistant","content":[{"type":"tool_use","name":"run","id":"c","input":INPUT}]},{"role":"user","content":[{"type":"tool_result","tool_use_id":"c","content":"ok"}]}]}"#.replace("INPUT",EXACT);
    let ir = request::parse(Messages, input.as_bytes()).unwrap();
    for dest in [Chat, Responses] {
        let out = request::upstream(&ir, dest, "m");
        let v = read(&out);
        let args = if dest == Chat {
            &v["messages"][0]["tool_calls"][0]["function"]["arguments"]
        } else {
            &v["input"][0]["arguments"]
        };
        assert_eq!(args, EXACT);
        let quoted = serde_json::to_string(EXACT).unwrap();
        for form in [EXACT, &quoted] {
            let bytes = std::str::from_utf8(&out).unwrap().replace(&quoted, form);
            let parsed = request::parse(dest, bytes.as_bytes()).unwrap();
            let answer = String::from_utf8(request::upstream(&parsed, Messages, "m")).unwrap();
            assert!(answer.contains(&format!("\"input\":{EXACT}")), "{answer}");
        }
    }
}

#[test]
fn tool_ids_and_image_variants_survive_both_legs() {
    for id in ["toolu_01AbC", "mp_abc", "agent/tool:7#💡"] {
        let q = json!({"instructions":"look","input":[{"role":"user","content":[{"type":"input_image","image_url":"https://img.invalid/x"}]},{"type":"function_call","call_id":id,"name":"see","arguments":"{}"},{"type":"function_call_output","call_id":id,"output":[{"type":"input_text","text":"screenshot"},{"type":"input_image","image_url":"data:image/png;base64,AQID"}]},{"role":"user","content":"continue"}]});
        let wire = encode(Responses, Messages, &q, "m");
        let turns = &wire["messages"];
        let out = turns[1]["content"][0]["id"].as_str().unwrap();
        assert!(
            out.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        );
        assert_eq!(out == id, id == "toolu_01AbC");
        assert_eq!(
            turns[0]["content"][0]["source"],
            json!({"type":"url","url":"https://img.invalid/x"})
        );
        let results = &turns[2]["content"];
        assert_eq!(results[0]["tool_use_id"], out);
        assert_eq!(results[0]["content"][0]["text"], "screenshot");
        assert_eq!(
            results[0]["content"][1]["source"],
            json!({"type":"base64","media_type":"image/png","data":"AQID"})
        );
        assert_eq!(results[1]["text"], "continue");
        let chat = encode(Messages, Chat, &wire, "m");
        assert_eq!(chat["messages"][2]["tool_calls"][0]["id"], id);
        assert_eq!(chat["messages"][3]["tool_call_id"], id);
        assert_eq!(
            chat["messages"][4]["content"][1]["image_url"]["url"],
            "data:image/png;base64,AQID"
        );
        let rsp = encode(Messages, Responses, &wire, "m");
        assert_eq!(rsp["input"][2]["call_id"], id);
        assert_eq!(
            rsp["input"][2]["output"][1]["image_url"],
            "data:image/png;base64,AQID"
        );
    }
}

#[test]
fn paired_results_keep_error_state_and_order() {
    let ask = json!({"system":"help","max_tokens":128,"stop_sequences":["STOP"],"messages":[{"role":"assistant","content":[{"type":"tool_use","name":"a","id":"a","input":{}},{"type":"tool_use","name":"b","id":"b","input":{}}]},{"role":"user","content":[{"type":"tool_result","tool_use_id":"b","content":"ok"},{"type":"tool_result","tool_use_id":"a","is_error":true,"content":"not found"},{"type":"text","text":"again"}]}]});
    let ir = request::parse(Messages, ask.to_string().as_bytes()).unwrap();
    assert!(matches!(
        &ir.turns[1].parts[1].content,
        Content::Result { failed: true, .. }
    ));
    let chat = read(&request::upstream(&ir, Chat, "m"));
    assert_eq!(chat["stop"], json!(["STOP"]));
    assert_eq!(chat["messages"][0]["content"], "help");
    assert_eq!(chat["messages"][2]["content"], "not found");
    assert_eq!(chat["messages"][3]["content"], "ok");
    assert_eq!(chat["messages"][4]["content"], "again");
    let rsp = read(&request::upstream(&ir, Responses, "m"));
    assert_eq!(rsp["instructions"], "help");
    assert_eq!(rsp["max_output_tokens"], 128);
    assert_eq!(rsp["input"][2]["call_id"], "b");
    assert_eq!(rsp["input"][3]["output"], "not found");
    assert_eq!(
        read(&request::upstream(&ir, Messages, "m"))["messages"][1]["content"][1]["is_error"],
        true
    );
}

#[test]
fn cache_boundaries_follow_client_and_model() {
    for (model, retention, hour) in [
        ("claude-sonnet-5", None, true),
        ("anthropic/claude-opus-5-5", Some("24h"), true),
        ("claude-opus-5", Some("in_memory"), false),
        ("glm-5", None, false),
    ] {
        for system in [true, false] {
            let mut q = json!({"input":"hi","tools":[{"type":"function","name":"f","parameters":{"type":"object"}}]});
            if let Some(r) = retention {
                q["prompt_cache_retention"] = r.into();
            }
            if system {
                q["instructions"] = "hello".into();
            }
            let v = encode(Responses, Messages, &q, model);
            let mark = if hour {
                json!({"type":"ephemeral","ttl":"1h"})
            } else {
                json!({"type":"ephemeral"})
            };
            assert_eq!(
                v[if system { "system" } else { "tools" }][0]["cache_control"],
                mark
            );
            assert_eq!(v["messages"][0]["content"][0]["cache_control"], mark);
            assert_eq!(v.to_string().matches("cache_control").count(), 2);
        }
    }
    let v = json!({"messages":[{"role":"user","content":[{"type":"text","text":"hi","cache_control":{"type":"ephemeral","ttl":"1h"}}]}]});
    assert_eq!(
        encode(Chat, Messages, &v, "m")["messages"][0]["content"][0]["cache_control"]["ttl"],
        "1h"
    );
}

#[test]
fn object_schema_root_and_nested_unions() {
    let first = json!({"type":"object","properties":{"mode":{"const":"create"},"name":{"type":"string"}},"required":["mode","name"]});
    let second = json!({"type":"object","properties":{"mode":{"const":"delete"},"id":{"type":"string"}},"required":["mode","id"]});
    let plain =
        json!({"type":"object","properties":{"x":{"anyOf":[{"type":"string"},{"type":"null"}]}}});
    let schemas = [
        json!({"anyOf":[first,second]}),
        json!({"oneOf":[{"$ref":"#/$defs/a"}],"$defs":{"a":first}}),
        json!({"allOf":[first,second]}),
        plain.clone(),
    ];
    let tools: Vec<_> = schemas
        .iter()
        .enumerate()
        .map(|(i, v)| json!({"type":"function","name":format!("f{i}"),"parameters":v}))
        .collect();
    let out = encode(
        Responses,
        Messages,
        &json!({"input":"hi","tools":tools,"parallel_tool_calls":false,"tool_choice":"required"}),
        "m",
    );
    assert_eq!(
        out["tool_choice"],
        json!({"type":"any","disable_parallel_tool_use":true})
    );
    let s = |i: usize| &out["tools"][i]["input_schema"];
    for i in 0..4 {
        assert_eq!(s(i)["type"], "object");
        for op in ["anyOf", "allOf", "oneOf"] {
            assert!(s(i).get(op).is_none());
        }
    }
    assert_eq!(s(0)["required"], json!(["mode"]));
    assert_eq!(s(0)["properties"].as_object().unwrap().len(), 3);
    assert_eq!(s(1)["properties"], first["properties"]);
    assert_eq!(s(2)["required"].as_array().unwrap().len(), 3);
    assert_eq!(s(3), &plain);
}

#[test]
fn thinking_budget_and_adaptive_versions() {
    for (cap, level, max, budget) in [
        (16384, "high", 16384, 15360),
        (32000, "high", 32000, 24000),
        (8192, "xhigh", 8192, 7168),
        (0, "high", 28096, 24000),
        (2048, "high", 2048, 0),
    ] {
        let q = json!({"input":"hi","max_output_tokens":cap,"reasoning":{"effort":level}});
        let v = encode(Responses, Messages, &q, "claude-sonnet-4-5-20250929");
        assert_eq!(v["max_tokens"], max);
        if budget == 0 {
            assert!(v.get("thinking").is_none());
        } else {
            assert_eq!(v["thinking"]["budget_tokens"], budget);
        }
    }
    for (model, effort) in [
        ("claude-opus-4-6", "max"),
        ("anthropic.claude-sonnet-4.6-v1", "max"),
        ("claude-opus-5-5", "xhigh"),
    ] {
        let v = encode(
            Chat,
            Messages,
            &json!({"messages":[],"reasoning_effort":"xhigh"}),
            model,
        );
        assert_eq!(
            v["thinking"],
            json!({"type":"adaptive","display":"summarized"})
        );
        assert_eq!(v["output_config"]["effort"], effort);
    }
}

#[test]
fn count_uses_utf8_bytes_and_raw_tool_fields() {
    let q = r#"{"system":"💡","messages":[{"role":"assistant","content":[{"type":"thinking","thinking":"1234"},{"type":"tool_use","input":{"z": 1.500},"name":"time"}]},{"role":"user","content":[{"type":"tool_result","content":[{"type":"text","text":"done"},{"type":"image","source":{"data":"AAAAAAAA"}}]}]}],"tools":[{"name":"time","description":"test","input_schema":{"type":"object"}}]}"#;
    assert_eq!(
        request::estimate(q.as_bytes()),
        Some((4 + 4 + 12 + 4 + 4 + 4 + 4 + 17) / 4)
    );
}
