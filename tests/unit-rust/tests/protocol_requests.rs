//! Wire cases for the first two HTTP codecs. Each request goes through the
//! public path so the same assertions apply to the gateway and library.
use moepie_protocol::{
    Protocol::{self, Chat, Responses},
    chat::Request,
    ir::{Content, Usage},
    request,
};
use serde_json::{Value, json};

fn translated(from: Protocol, v: Value) -> Value {
    let ir = request::parse(from, &serde_json::to_vec(&v).unwrap()).unwrap();
    let to = if from == Chat { Responses } else { Chat };
    serde_json::from_slice(&request::upstream(&ir, to, "real")).unwrap()
}

fn native(wire: Protocol, raw: &str) -> String {
    let bytes = Request::parse(raw.as_bytes()).unwrap().native("real", wire);
    String::from_utf8(bytes).unwrap()
}

#[test]
fn native_ultra_only_changes_the_protocol_effort_field() {
    let raw = r#"{ "model":"real", "reasoning_effort":"ultra", "reasoning": {"summary":"ultra", "effort":"ultra"}, "other":[1.50,{"effort":"ultra"}] }"#;
    assert_eq!(native(Chat, raw), raw.replacen("ultra", "max", 1));
    assert_eq!(
        native(Responses, raw),
        raw.replacen(r#""effort":"ultra""#, r#""effort":"max""#, 1)
    );
    let plain = raw.replace("ultra", "xhigh");
    for wire in [Chat, Responses] {
        assert_eq!(native(wire, &plain), plain);
    }
}

#[test]
fn generation_options_and_schemas_cross_both_ways() {
    let schema = json!({"name":"answer","strict":true,"schema":{"type":"object"}});
    let r = translated(
        Chat,
        json!({"model":"p/real","messages":[{"role":"developer","content":"rules"},{"role":"user","content":"hi"}],
        "max_tokens":90,"max_completion_tokens":22,"top_p":0.5,"temperature":0.0,"reasoning_effort":"high",
        "response_format":{"type":"json_schema","json_schema":schema},"service_tier":"priority","prompt_cache_key":"topic",
        "tools":[{"type":"function","function":{"name":"run","strict":true,"parameters":{"type":"object"}}}],"parallel_tool_calls":false,
        "tool_choice":{"type":"function","function":{"name":"run"}},"unknown":"private","stop":["x"]}),
    );
    assert_eq!(r["instructions"], "rules");
    assert_eq!(r["max_output_tokens"], 22);
    assert_eq!(r["store"], false);
    assert_eq!(r["reasoning"]["effort"], "high");
    assert_eq!(r["tools"][0]["strict"], true);
    assert_eq!(r["tool_choice"], json!({"type":"function","name":"run"}));
    assert!(r.get("unknown").is_none() && r.get("stop").is_none());
    let c = translated(Responses, r);
    assert_eq!(
        c["messages"],
        json!([{"role":"system","content":"rules"},{"role":"user","content":"hi"}])
    );
    assert_eq!(c["max_tokens"], 22);
    assert_eq!(c["reasoning_effort"], "high");
    assert_eq!(c["temperature"], 0.0);
    assert_eq!(c["top_p"], 0.5);
    assert_eq!(c["response_format"]["json_schema"], schema);
    assert_eq!(c["prompt_cache_key"], "topic");
    assert_eq!(c["parallel_tool_calls"], false);
    assert_eq!(c["tool_choice"]["function"]["name"], "run");
    assert_eq!(c["service_tier"], "priority");
    assert_eq!(c["stream_options"]["include_usage"], true);
}

#[test]
fn chat_custom_tools_keep_free_form_input_in_definitions_choice_and_history() {
    let raw = "  {\"a\":1}\n🪶  ";
    let tool = json!({"name":"patch","description":"edit","format":{"type":"grammar","definition":"start: word"}});
    let mut chat = json!({
        "messages":[{"role":"assistant","tool_calls":[{"id":"c","type":"custom","custom":{"name":"patch","input":raw}}]},
            {"role":"tool","tool_call_id":"c","content":"done"}],
        "tools":[{"type":"custom","custom":tool}],
        "tool_choice":{"type":"custom","custom":{"name":"patch"}}
    });
    let r = translated(Chat, chat.clone());
    assert_eq!(r["tools"][0]["name"], "patch");
    assert!(
        r["tools"][0]["description"]
            .as_str()
            .unwrap()
            .contains("start: word")
    );
    assert_eq!(r["tools"][0]["parameters"]["required"], json!(["input"]));
    assert_eq!(r["tool_choice"], json!({"type":"function","name":"patch"}));
    assert_eq!(r["input"][0]["name"], "patch");
    assert_eq!(r["input"][0]["arguments"], json!({"input":raw}).to_string());
    assert_eq!(r["input"][1]["call_id"], "c");
    assert_eq!(r["input"][1]["output"], "done");
    chat["tools"][0] = tool;
    chat["tools"][0]["type"] = "custom".into();
    chat["tool_choice"] = json!({"type":"custom","name":"patch"});
    chat["messages"][0]["tool_calls"][0] =
        json!({"type":"custom","id":"c","name":"patch","input":raw});
    assert_eq!(translated(Chat, chat), r);
}

#[test]
fn allowed_tools_only_offer_the_named_subset() {
    let mut req = json!({"input":"hi","tools":[{"type":"function","name":"forbidden"},{"type":"namespace","name":"box","tools":[{"type":"function","name":"safe"}]}],
        "tool_choice":{"type":"allowed_tools","mode":"required","tools":[{"type":"function","namespace":"box","name":"safe"}]}});
    let c = translated(Responses, req.clone());
    assert_eq!(c["tools"].as_array().unwrap().len(), 1);
    assert_eq!(c["tools"][0]["function"]["name"], "box__safe");
    assert_eq!(c["tool_choice"], "required");
    req["tool_choice"]["tools"] = json!([]);
    let c = translated(Responses, req);
    assert!(c.get("tools").is_none() && c.get("tool_choice").is_none());
}

#[test]
fn history_groups_results_and_keeps_late_instructions_in_place() {
    let q = json!({"instructions":"one","input":[{"role":"developer","content":"two"},
        {"role":"user","content":"read"},{"type":"function_call","call_id":"a","name":"f","arguments":"{}"},
        {"type":"function_call","call_id":"b","name":"f","arguments":{"b":1}},
        {"type":"function_call_output","call_id":"b","output":"B"},{"role":"assistant","content":"wait"},
        {"type":"function_call_output","call_id":"a","output":"A"},
        {"role":"system","content":"now"}]});
    let c = translated(Responses, q);
    let m = &c["messages"];
    assert_eq!(m[0]["content"], "one\n\ntwo");
    assert_eq!(m[2]["tool_calls"][1]["function"]["arguments"], r#"{"b":1}"#);
    assert_eq!(
        m[3],
        json!({"role":"tool","tool_call_id":"a","content":"A"})
    );
    assert_eq!(
        m[4],
        json!({"role":"tool","tool_call_id":"b","content":"B"})
    );
    assert_eq!(m[5]["content"], "wait");
    assert_eq!(
        m[6]["content"],
        "<system-reminder>\nnow\n</system-reminder>"
    );
}

#[test]
fn thinking_signatures_and_cache_boundaries_stay_separate() {
    for (spelling, want) in [
        (
            json!({"reasoning_content":"first","reasoning":"second"}),
            "first",
        ),
        (json!({"reasoning":"second"}), "second"),
        (json!({"reasoning_details":[{"text":"detail"}]}), "detail"),
    ] {
        let mut m = spelling;
        m["role"] = "assistant".into();
        m["content"] =
            json!([{"type":"text","text":"shown","cache_control":{"type":"ephemeral","ttl":"1h"}}]);
        let ir = request::parse(Chat, json!({"messages":[m]}).to_string().as_bytes()).unwrap();
        let p = &ir.turns[0].parts;
        assert!(matches!(&p[0].content,Content::Thinking(s) if s==want));
        assert_eq!(p[1].cache.as_ref().unwrap().ttl.as_deref(), Some("1h"));
        assert_eq!(p.len(), 2);
    }
    let ir=request::parse(Responses,br#"{"input":[{"type":"reasoning","encrypted_content":"sealed"},{"role":"user","content":"go"}]}"#).unwrap();
    assert!(
        matches!(&ir.turns[0].parts[0].content,Content::Redacted(s) if s.issuer=="responses" && s.data=="sealed")
    );
    let out: Value = serde_json::from_slice(&request::upstream(&ir, Chat, "real")).unwrap();
    assert_eq!(out["messages"], json!([{"role":"user","content":"go"}]));
}

#[test]
fn images_keep_detail_and_tool_results_follow_their_calls() {
    let c = translated(
        Responses,
        json!({"input":[{"role":"user","content":[{"type":"input_image","image_url":"data:image/png;base64,AQ==","detail":"original"}]},
        {"type":"function_call","call_id":"a","name":"view"},{"type":"function_call_output","call_id":"a","output":[{"type":"input_text","text":"caption"},{"type":"input_image","image_url":"https://example.invalid/a","detail":"low"}]}]}),
    );
    let m = &c["messages"];
    assert_eq!(m[0]["content"][0]["image_url"]["detail"], "high");
    assert_eq!(m[2]["role"], "tool");
    assert!(m[2]["content"].as_str().unwrap().starts_with("caption"));
    assert_eq!(m[3]["role"], "user");
    assert_eq!(m[3]["content"][1]["image_url"]["detail"], "low");
    let r = translated(Chat, c);
    assert_eq!(
        r["input"][0]["content"][0]["image_url"],
        "data:image/png;base64,AQ=="
    );
    assert_eq!(r["input"][0]["content"][0]["detail"], "high");
}

#[test]
fn native_chat_repairs_only_the_affected_fields() {
    let raw = r#"{ "model":"p/real", "temperature":0.70, "messages":[{"role":"developer","content":"a"},{"role":"user","content":[{"type":"text","text":"b"}]},{"role":"assistant","content":null,"reasoning_content":"cut"},{"role":"user","content":"c"},{"role":"assistant","content":"","prefix":true}],"tools":[{"name":"f","inputSchema":{"type":"object"},"cache_control":{"type":"ephemeral"}}]}"#;
    let sent = native(Chat, raw);
    assert!(sent.contains("0.70"));
    let v: Value = serde_json::from_str(&sent).unwrap();
    assert_eq!(
        v["messages"],
        json!([{"role":"system","content":"a"},{"role":"user","content":"b\n\nc"},{"role":"assistant","content":"","prefix":true}])
    );
    assert_eq!(
        v["tools"][0],
        json!({"type":"function","function":{"name":"f","parameters":{"type":"object"}},"cache_control":{"type":"ephemeral"}})
    );
    let clean = r#"{ "model":"real", "messages":[{"role":"assistant","content":"x","n":1.50}],"tools":[{"type":"function","function":{"name":"f"}}]}"#;
    assert_eq!(native(Chat, clean), clean);
}

#[test]
fn calls_without_ids_are_stable_and_missing_results_are_explicit() {
    let raw = r#"{"model":"real","messages":[{"role":"assistant","tool_calls":[{"function":{"name":"f"}},{"function":{"name":"g"}}]},{"role":"tool","content":"first"}]}"#;
    let once = native(Chat, raw);
    assert_eq!(once, native(Chat, &once));
    let v: Value = serde_json::from_str(&once).unwrap();
    let m = &v["messages"];
    assert_ne!(m[0]["tool_calls"][0]["id"], m[0]["tool_calls"][1]["id"]);
    assert_eq!(m[0]["tool_calls"][0]["id"], m[1]["tool_call_id"]);
    assert_ne!(m[0]["tool_calls"][0]["id"], Value::Null);
    assert_eq!(m[1]["content"], "first");
    assert!(m[2]["content"].as_str().unwrap().contains("unavailable"));
    let r = translated(Chat, serde_json::from_str(raw).unwrap());
    assert_eq!(r["input"][0]["call_id"], r["input"][2]["call_id"]);
    assert_eq!(r["input"][3]["call_id"], r["input"][1]["call_id"]);
    assert!(
        r["input"][3]["output"]
            .as_str()
            .unwrap()
            .contains("unavailable")
    );
}

#[test]
fn interrupted_batches_keep_first_results_and_steering_after_tools() {
    let q = json!({"model":"real","messages":[
        {"role":"assistant","tool_calls":[{"id":"a","function":{"name":"f"}}]},
        {"role":"assistant","tool_calls":[{"id":"b","function":{"name":"g"}}]},
        {"role":"developer","content":"now"},
        {"role":"tool","tool_call_id":"b","content":"B"},
        {"role":"tool","tool_call_id":"b","content":"duplicate"},
        {"role":"assistant","content":null,"reasoning":"hidden"},
        {"role":"tool","tool_call_id":"a","content":"A"},
        {"role":"user","content":"continue"},
        {"role":"tool","tool_call_id":"lost","content":"orphan"}
    ]});
    let sent = native(Chat, &q.to_string());
    assert_eq!(native(Chat, &sent), sent);
    let c: Value = serde_json::from_str(&sent).unwrap();
    let m = c["messages"].as_array().unwrap();
    assert_eq!(m.len(), 5);
    assert_eq!(m[0]["tool_calls"].as_array().unwrap().len(), 2);
    assert_eq!(
        (m[1]["content"].as_str(), m[2]["content"].as_str()),
        (Some("B"), Some("A"))
    );
    assert_eq!(m[3], json!({"role":"system","content":"now"}));
    assert_eq!(m[4], json!({"role":"user","content":"continue\n\norphan"}));
    let clean = r#"{ "model":"real", "messages":[{"role":"assistant","tool_calls":[{"id":"a","function":{"name":"f","arguments":"{}"}}]},{"role":"tool","tool_call_id":"a","content":"A"}] }"#;
    assert_eq!(native(Chat, clean), clean);
}

#[test]
fn native_responses_repairs_runs_without_reformatting_clean_input() {
    let clean = r#"{ "model":"real", "input":[{"type":"function_call","call_id":"x","name":"f","n":1.50},{"type":"function_call_output","call_id":"x","output":"ok"}],"client_metadata":{"key":"ok"}}"#;
    assert_eq!(native(Responses, clean), clean);
    let raw = r#"{"model":"real","input":[{"type":"function_call","call_id":"x","name":"f"},{"role":"user","content":"after"},{"type":"function_call_output","call_id":"x","output":"ok"},{"type":"function_call_output","output":[{"type":"input_image","image_url":"data:..."}]},{"type":"function_call","call_id":"y","name":"g"}]}"#;
    let r: Value = serde_json::from_str(&native(Responses, raw)).unwrap();
    let i = &r["input"];
    assert_eq!(i[1]["output"], "ok");
    assert_eq!(i[2]["content"], "after");
    assert_eq!(i[3]["role"], "user");
    assert_eq!(i[3]["content"][0]["detail"], "auto");
    assert_eq!(i[5]["call_id"], "y");
}

#[test]
fn partial_prefix_and_media_survive_interrupted_turns() {
    let raw = r#"{ "model":"re\u0061l", "messages":[{"role":"assistant","content":null,"partial":true},{"role":"assistant","content":"","prefix":true},{"role":"assistant","content":"","refusal":"denied"}] }"#;
    assert_eq!(native(Chat, raw), raw);
    let raw = r#"{"model":"real","messages":[{"role":"user","content":"look"},{"role":"assistant","content":" "},{"role":"user","content":[{"type":"image_url","image_url":{"url":"data:image/png;base64,AQ=="}}]}]}"#;
    let v: Value = serde_json::from_str(&native(Chat, raw)).unwrap();
    assert_eq!(v["messages"].as_array().unwrap().len(), 1);
    assert_eq!(v["messages"][0]["content"][0]["text"], "look");
    assert_eq!(v["messages"][0]["content"][1]["type"], "image_url");
    for cut in [
        json!({"type":"reasoning","summary":[{"text":"private"}]}),
        json!({"role":"assistant","content":[]}),
    ] {
        let c = translated(
            Responses,
            json!({"input":[{"role":"user","content":"hi"},cut,{"role":"user","content":"continue"}]}),
        );
        assert_eq!(
            c["messages"],
            json!([{"role":"user","content":"hi\n\ncontinue"}])
        );
    }
}

#[test]
fn embedded_tools_join_once_without_replacing_existing_definitions() {
    let f = json!({"type":"function","function":{"name":"f","description":"original"}});
    let q = json!({"model":"real","messages":[{"role":"system","tools":[{"name":"f"},{"name":"g"}]},
        {"role":"developer","content":"rules","tools":[{"name":"h"}]},{"role":"user","content":"ok"}],"tools":[f]});
    for top in [true, false] {
        let mut q = q.clone();
        if !top {
            q.as_object_mut().unwrap().remove("tools");
        }
        let raw = native(Chat, &q.to_string());
        let c: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(
            c["messages"],
            json!([{"role":"system","content":"rules"},{"role":"user","content":"ok"}])
        );
        assert_eq!(c["tools"].as_array().unwrap().len(), 3);
        if top {
            assert_eq!(c["tools"][0], f);
        }
        assert_eq!(c["tools"][2]["function"]["name"], "h");
        assert_eq!(raw, native(Chat, &raw));
        let r = translated(Chat, q);
        assert_eq!(r["tools"][1]["name"], "g");
        assert_eq!(r["instructions"], "rules");
    }
    let q = json!({"input":[{"type":"additional_tools","tools":[{"type":"namespace","name":"functions","tools":[{"name":"f","type":"function"}]}]},
        {"type":"agent_message","content":[{"type":"input_text","text":"run"}]},{"type":"function_call","namespace":"functions","name":"f","call_id":"a"},
        {"type":"function_call_output","call_id":"a","output":"ok"},{"type":"configuration_update","reasoning":{"effort":"high"}}],"reasoning":{}});
    let c = translated(Responses, q);
    assert_eq!(c["messages"][0], json!({"role":"user","content":"run"}));
    assert_eq!(c["messages"][1]["tool_calls"][0]["function"]["name"], "f");
    assert_eq!(c["tools"][0]["function"]["name"], "f");
    assert_eq!(c["reasoning_effort"], "high");
}

#[test]
fn system_and_tool_breakpoints_survive_until_encoding() {
    let mark = json!({"type":"ephemeral","ttl":"1h"});
    let q = json!({"messages":[{"role":"system","content":[{"type":"text","text":"first","cache_control":mark},{"type":"text","text":"second"}]}],
        "tools":[{"type":"function","function":{"name":"read"},"cache_control":mark}]});
    let ir = request::parse(Chat, q.to_string().as_bytes()).unwrap();
    assert_eq!(ir.instructions.len(), 2);
    assert_eq!(
        ir.instructions[0].cache.as_ref().unwrap().ttl.as_deref(),
        Some("1h")
    );
    assert!(ir.instructions[1].cache.is_none());
    assert!(ir.tools[0].cache.is_some());
    let sent = translated(Chat, q);
    assert_eq!(sent["instructions"], "firstsecond");
    assert!(!sent.to_string().contains("cache_control"));
}

#[test]
fn usage_snapshots_do_not_sum_or_erase_missing_counters() {
    let mut u = Usage {
        input: Some(10),
        output: Some(2),
        ..Usage::default()
    };
    assert!(u.cache_read.is_none());
    u.update(Usage {
        output: Some(5),
        cache_read: Some(0),
        cache_write_1h: Some(2),
        ..Usage::default()
    });
    assert_eq!(
        (u.input, u.output, u.cache_read, u.cache_write_1h),
        (Some(10), Some(5), Some(0), Some(2))
    );
}
