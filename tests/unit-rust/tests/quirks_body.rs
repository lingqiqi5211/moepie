use moepie_protocol::{
    Protocol::{self, *},
    quirks::{Options, Rules},
    request, signature,
};
use serde_json::{Value, json};

// Run the identical body with a deceptive suffix for every positive case.
fn send(host: &str, model: &str, wire: Protocol, q: Value) -> Value {
    let bytes = serde_json::to_vec_pretty(&q).unwrap();
    let fake = format!("{host}.example");
    let other = Rules::new(&fake, "", "unrelated");
    let mut control = q.clone();
    // These fields trigger content rules even on an unrelated endpoint.
    if wire == Messages {
        control.as_object_mut().unwrap().remove("safeguards");
        control.as_object_mut().unwrap().remove("system");
        if let Some(t) = control.get_mut("thinking").and_then(Value::as_object_mut) {
            t.remove("display");
        }
    }
    if wire == Responses
        && let Some(items) = control["input"].as_array_mut()
    {
        for item in items {
            if let Some(parts) = item.get_mut("content").and_then(Value::as_array_mut) {
                for p in parts {
                    if p["detail"] == "original" {
                        p["detail"] = "high".into();
                    }
                }
            }
        }
    }
    let expected = serde_json::to_vec_pretty(&control).unwrap();
    let copy = expected.clone();
    let address = copy.as_ptr();
    let same = other.body(wire, copy, Options::default());
    assert_eq!(same.as_ptr(), address);
    assert_eq!(same, expected);
    let rules = Rules::new(host, "", model);
    serde_json::from_slice(&rules.body(wire, bytes, Options::default())).unwrap()
}

#[test]
fn token_names_stream_and_thinking_are_targeted() {
    let chat = json!({"max_tokens":36,"thinking":{"type":"enabled"},"enable_thinking":true,"stream":false});
    for host in [
        "api.openai.com",
        "demo.openai.azure.com",
        "bedrock-runtime.us-east-1.amazonaws.com",
        "bedrock-mantle.us-east-1.api.aws",
    ] {
        let v = send(host, "m", Chat, chat.clone());
        assert_eq!(v["max_completion_tokens"], 36);
        assert!(v.get("max_tokens").is_none());
        assert_eq!(v.get("thinking").is_some(), host.starts_with("bedrock"));
        assert_eq!(
            v.get("enable_thinking").is_some(),
            host.starts_with("bedrock")
        );
    }
    assert_eq!(
        send(
            "api.deepseek.com",
            "m",
            Chat,
            json!({"max_completion_tokens":8})
        ),
        json!({"max_tokens":8})
    );
    let both = json!({"max_tokens":10,"max_completion_tokens":8});
    assert_eq!(send("api.deepseek.com", "m", Chat, both.clone()), both);
    let collected = send("dashscope.aliyuncs.com", "qwen", Chat, chat);
    assert_eq!(collected["stream"], true);
    assert_eq!(collected["stream_options"]["include_usage"], true);
    let stream = json!({"stream":true,"stream_options":{"include_usage":false}});
    assert_eq!(
        send("dashscope.aliyuncs.com", "qwen", Chat, stream.clone()),
        stream
    );
    for host in [
        "openrouter.ai",
        "opencode.ai",
        "api.siliconflow.cn",
        "integrate.api.nvidia.com",
    ] {
        assert_eq!(send(host, "deepseek", Chat, both.clone()), both);
    }
}

#[test]
fn output_limits_include_budget_and_do_not_fill_unrelated_native_requests() {
    let opts = Options {
        output: Some(4096),
        ..Default::default()
    };
    let run = |h, wire, q: Value| {
        serde_json::from_slice::<Value>(&Rules::new(h, "", "m").body(
            wire,
            q.to_string().into_bytes(),
            opts,
        ))
        .unwrap()
    };
    assert_eq!(run("api.deepseek.com", Chat, json!({}))["max_tokens"], 4096);
    assert_eq!(run("api.deepseek.com.example", Chat, json!({})), json!({}));
    assert_eq!(
        run(
            "api.deepseek.com",
            Messages,
            json!({"max_tokens":9000,"thinking":{"type":"enabled","budget_tokens":6000}})
        )["thinking"]["budget_tokens"],
        4095
    );
    assert_eq!(
        run(
            "openrouter.ai",
            Responses,
            json!({"max_output_tokens":5000})
        )["max_output_tokens"],
        4096
    );
    assert_eq!(
        run(
            "generativelanguage.googleapis.com",
            Gemini,
            json!({"generationConfig":{"maxOutputTokens":5000}})
        )["generationConfig"]["maxOutputTokens"],
        4096
    );
}

#[test]
fn kimi_locks_only_new_models_and_recovers_details() {
    let ark = "ark.cn-beijing.volces.com";
    let body = br#"{"temperature":0.5}"#;
    for (h, base, locked) in [
        (ark, None, false),
        (ark, Some(ark), true),
        ("ark.cn-beijing.volces.com.example", Some(ark), false),
    ] {
        let result = Rules::new(h, "", "kimi-k2.5")
            .messages_endpoint(base, None)
            .body(Messages, body.to_vec(), Default::default());
        assert_eq!(result != body, locked);
    }
    for h in [
        "api.moonshot.ai",
        "api.moonshot.cn",
        "api.kimi.ai",
        "api.kimi.com",
        "ark.cn-beijing.volces.com",
    ] {
        for m in ["kimi-for-coding", "vendor/Kimi-K2.5", "K2.6-foo", "kimi-k3"] {
            let q = json!({"temperature":0.7,"top_p":0.8,"messages":[{"role":"assistant","reasoning_details":[{"text":"a"},{"summary":"b"}]}]});
            let v = send(h, m, Chat, q.clone());
            assert!(v.get("temperature").is_none() && v.get("top_p").is_none());
            if !h.starts_with("ark.") {
                assert_eq!(
                    v["messages"][0],
                    json!({"role":"assistant","reasoning_content":"ab"})
                );
            }
            assert_eq!(send(h, "kimi-k2-thinking", Chat, q)["temperature"], 0.7);
        }
    }
}

#[test]
fn deepseek_visible_history_covers_all_three_wires() {
    let h = "api.deepseek.com";
    let m = "deepseek-v4";
    let v = send(
        h,
        m,
        Chat,
        json!({"messages":[{"role":"assistant","reasoning":"abc","tool_calls":[{}]},{"role":"tool"},{"role":"assistant","content":"done"}]}),
    );
    assert_eq!(v["messages"][0]["reasoning_content"], "abc");
    assert_eq!(v["messages"][2]["reasoning_content"], " ");
    let v = send(
        h,
        m,
        Responses,
        json!({"input":[{"role":"assistant"},{"type":"reasoning","summary":[{"text":"abc"}]},{"type":"function_call"},{"type":"function_call_output"},{"role":"assistant"}]}),
    );
    assert_eq!(v["input"][0]["content"][0]["text"], "abc");
    assert_eq!(v["input"][4]["content"][0]["text"], " ");
    let data=br#"{"messages":[{"role":"assistant","content":[{"type":"tool_use","input":{"z":900719925474099312345,"a":1.20}}]},{"role":"user","content":[{"type":"tool_result"}]},{"role":"assistant","content":[{"type":"text","text":"ok"}]}]}"#;
    let out = Rules::new(h, "", m).body(Messages, data.to_vec(), Options::default());
    assert!(
        std::str::from_utf8(&out)
            .unwrap()
            .contains(r#"{"z":900719925474099312345,"a":1.20}"#)
    );
    let v: Value = serde_json::from_slice(&out).unwrap();
    for i in [0, 2] {
        assert_eq!(v["messages"][i]["content"][0]["thinking"], " ");
    }
    assert_eq!(
        Rules::new("api.deepseek.com.example", "", "ordinary").body(
            Messages,
            data.to_vec(),
            Options::default()
        ),
        data
    );
    for host in [
        "relay.example",
        "api.deepseek.com.example",
        "a.services.ai.azure.com",
        "a.cognitiveservices.azure.com",
        "a.openai.azure.com",
    ] {
        let r = Rules::new(host, "", m);
        let v = send(
            host,
            m,
            Responses,
            json!({"input":[{"type":"function_call"}]}),
        );
        assert_eq!(
            v["input"][0]["type"] == "reasoning",
            host != "a.openai.azure.com"
        );
        assert_eq!(r.body(Messages, data.to_vec(), Default::default()), out);
        assert_eq!(
            send(
                host,
                m,
                Chat,
                json!({"messages":[{"role":"assistant","tool_calls":[{}]}]})
            )["messages"][0]["reasoning_content"],
            " "
        );
        assert_eq!(
            send(
                host,
                "other",
                Responses,
                json!({"input":[{"type":"function_call"}]})
            )["input"][0]["type"],
            "function_call"
        );
    }
}

#[test]
fn responses_filters_touch_only_the_intended_items() {
    let q = json!({"tool_choice":"auto","input":[{"type":"reasoning","content":null},{"type":"reasoning","encrypted_content":"opaque"},{"role":"user","content":[{"type":"input_image","detail":"original"}]},{"type":"function_call","arguments":"opaque"}]});
    let x = send("api.x.ai", "grok", Responses, q.clone());
    assert!(x.get("tool_choice").is_none());
    assert!(x["input"][0].get("content").is_none());
    assert_eq!(x["input"][2]["content"][0]["detail"], "high");
    for h in ["demo.openai.azure.com", "api.openai.com"] {
        let v = send(h, "m", Responses, q.clone());
        assert_eq!(v["input"].as_array().unwrap().len(), 3);
        assert_eq!(v["input"][0]["encrypted_content"], "opaque");
        assert_eq!(v["input"][1]["content"][0]["detail"], "original");
    }
    let v = send(
        "api.x.ai",
        "grok",
        Messages,
        json!({"system":"top","messages":[{"role":"system","content":"extra"},{"role":"user","content":"hi"}]}),
    );
    assert_eq!(v["system"][1]["text"], "extra");
    assert_eq!(v["messages"][0]["role"], "user");
}

#[test]
fn access_programs_reach_openai_alone() {
    let body = br#"{"access_programs":{"cyber":"standard"}, "input":"hi","n":1.20}"#;
    let plain = br#"{"input":"access_programs","n":1.20}"#;
    for (host, kept) in [
        ("api.openai.com", true),
        ("eu.api.openai.com", true),
        ("api.openai.com.example", false),
        ("notopenai.com", false),
        ("opencode.ai", false),
        ("a.openai.azure.com", false),
    ] {
        for model in ["gpt-5", "deepseek-v4"] {
            let run = |b: &[u8]| {
                Rules::new(host, "", model).body(Responses, b.to_vec(), Default::default())
            };
            let expected: &[u8] = if kept {
                body
            } else {
                br#"{"input":"hi","n":1.20}"#
            };
            assert_eq!(run(body), expected, "{host}");
            assert_eq!(run(plain), plain);
        }
    }
}

#[test]
fn cline_pin_respects_free_and_explicit_routes() {
    let pin = |host, m, q: Value| {
        serde_json::from_slice::<Value>(&Rules::new(host, "", m).body(
            Chat,
            q.to_string().into_bytes(),
            Options {
                pin_upstream: true,
                ..Default::default()
            },
        ))
        .unwrap()
    };
    let h = "api.cline.bot";
    for (m, maker) in [("x/deepseek-v4", "deepseek"), ("glm-5.2", "zai")] {
        assert_eq!(
            pin(h, m, json!({}))["providerOptions"]["gateway"]["only"][0],
            maker
        );
        assert_eq!(pin("api.cline.bot.example", m, json!({})), json!({}));
        assert_eq!(pin(h, m, json!({"provider":{}})), json!({"provider":{}}));
    }
    assert_eq!(
        pin(h, "glm-5.3-flash", json!({}))["provider"]["only"][0],
        "z-ai"
    );
    assert_eq!(pin(h, "cline-free/glm", json!({})), json!({}));
}

#[test]
fn messages_fit_budget_sampling_and_disabled_modes() {
    let q = json!({"thinking":{"type":"enabled","budget_tokens":10000,"display":"omitted"},"top_k":1,"temperature":0.3});
    let h = "api.anthropic.com";
    let v = send(h, "claude-opus-4-7", Messages, q.clone());
    assert_eq!(v["output_config"]["effort"], "medium");
    assert_eq!(
        v["thinking"],
        json!({"type":"adaptive","display":"omitted"})
    );
    assert!(v.get("top_k").is_none());
    let limited = br#"{"input":"hello","max_output_tokens":8192,"reasoning":{"effort":"max"}}"#;
    for (host, model) in [
        ("api.deepseek.com", "deepseek-v4"),
        ("api.z.ai", "glm-5.3"),
        ("api.minimax.io", "MiniMax-M3.1-flash"),
    ] {
        let encode = |h| {
            let r = Rules::new(h, "", model);
            let mut ir = request::for_upstream(Responses, Messages, limited).unwrap();
            r.prepare(&mut ir, Messages);
            serde_json::from_slice::<Value>(&r.body(
                Messages,
                request::encode_for(&ir, Messages, r),
                Options {
                    translated: true,
                    ..Default::default()
                },
            ))
            .unwrap()
        };
        let v = encode(host);
        assert_eq!(v["thinking"]["budget_tokens"], 7168);
        assert_eq!(v["output_config"]["effort"], "max");
        assert_eq!(
            encode(&format!("{host}.example"))
                .get("output_config")
                .is_some(),
            host != "api.deepseek.com"
        );
    }
    let off = json!({"thinking":{"type":"disabled"},"output_config":{"effort":"max"}});
    let a = send(h, "claude-sonnet-5-5", Messages, off.clone());
    assert_eq!(a["thinking"]["type"], "between_tools");
    assert_eq!(a["output_config"]["effort"], "high");
    assert!(
        send(h, "claude-opus-5-5", Messages, off)
            .get("thinking")
            .is_none()
    );
    for (host, m, e) in [
        ("api.deepseek.com", "deepseek", "high"),
        ("api.z.ai", "glm-5.3", "high"),
        ("api.minimax.io", "MiniMax-M3.1-flash", "medium"),
    ] {
        let v = send(host, m, Messages, q.clone());
        assert_eq!(v["output_config"]["effort"], e);
        assert!(v["thinking"].get("display").is_none());
    }
}

#[test]
fn relay_rules_use_the_model_and_request_contents() {
    for h in ["127.0.0.1", "relay.example", "api.anthropic.com.example"] {
        let q = json!({"safeguards":{},"system":"x-anthropic-billing-header: k=v;\n<severity>","messages":[{"role":"user","content":"<transcript> hi"}],"max_tokens":500,"temperature":0.7,"thinking":{"type":"enabled","budget_tokens":256,"display":"omitted"}});
        let claude = send(h, "claude-opus-4-7", Messages, q.clone());
        assert!(claude.get("safeguards").is_some() && claude.get("temperature").is_none());
        assert_eq!(
            claude["thinking"],
            json!({"type":"adaptive","display":"omitted"})
        );
        assert_eq!(claude["max_tokens"], 500);
        assert_eq!(
            send(h, "glm-5.2", Messages, q.clone())["output_config"]["effort"],
            "high"
        );
        let plain = send(h, "ordinary", Messages, q);
        assert!(plain.get("safeguards").is_none() && plain["thinking"].get("display").is_none());
        assert_eq!(plain["max_tokens"], 2548);
        assert_eq!(plain["system"], "<severity>");
        assert_eq!(plain["temperature"], 0.7);
        assert_eq!(
            send(
                h,
                "claude-sonnet-5-5",
                Messages,
                json!({"thinking":{"type":"disabled"}})
            )["thinking"]["type"],
            "between_tools"
        );
        let image = json!({"input":[{"type":"function_call_output","output":[{"type":"input_image","detail":"original"}]}]});
        let out = Rules::new(h, "", "m").body(
            Responses,
            image.to_string().into_bytes(),
            Default::default(),
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&out).unwrap()["input"][0]["output"][0]["detail"],
            "high"
        );
    }
}

#[test]
fn messages_clean_billing_betas_and_deferred_tools() {
    let q = json!({"metadata":{},"safeguards":{},"anthropic_beta":["advanced-tool-use-2025-11-20","redact-thinking-2026-02-12"],"system":"x-anthropic-billing-header: a=b;\n<block>","messages":[{"role":"user","content":"<transcript> Hi"}],"max_tokens":500});
    let v = send("bedrock-runtime.us-east-1.amazonaws.com", "m", Messages, q);
    assert_eq!(v["anthropic_beta"], json!(["tool-search-tool-2025-10-19"]));
    assert!(v.get("metadata").is_none() && v.get("safeguards").is_none());
    assert_eq!(v["system"], "<block>");
    assert_eq!(v["max_tokens"], 2548);
    for (h, m) in [("api.kimi.com", "m"), ("opencode.ai", "deepseek")] {
        let v = send(
            h,
            m,
            Messages,
            json!({"messages":[{"role":"user","content":[{"type":"tool_addition","tool":{"type":"tool_definition","definition":{"name":"lookup"}}},{"type":"tool_reference"},{"type":"text","text":"ok"}]}]}),
        );
        assert_eq!(v["tools"][0]["name"], "lookup");
        assert_eq!(v["messages"][0]["content"][0]["text"], "ok");
    }
}

#[test]
fn billing_follows_the_target_wire_even_for_claude() {
    let data=br#"{"system":"x-anthropic-billing-header: a=b;\n<block>","max_tokens":500,"messages":[{"role":"user","content":"<transcript> hi"}]}"#;
    for wire in [Chat, Responses, Gemini, Messages] {
        for model in ["claude-sonnet-4-6", "ordinary"] {
            let mut req = request::for_upstream(Messages, wire, data).unwrap();
            let rules = Rules::new("relay.example", "", model);
            rules.prepare(&mut req, wire);
            let body = String::from_utf8(request::encode_for(&req, wire, rules)).unwrap();
            assert_eq!(
                body.contains("x-anthropic-billing-header"),
                wire == Messages && model != "ordinary"
            );
            assert!(body.contains("<block>"));
            assert_eq!(
                req.max_tokens,
                Some(if model == "ordinary" { 2548 } else { 500 })
            );
        }
    }
}

#[test]
fn translated_thoughts_follow_the_target() {
    let q=br#"{"input":[{"type":"reasoning","summary":[{"text":"why"}]},{"role":"assistant","content":"ok"},{"role":"user","content":"again"}],"reasoning":{"effort":"high"}}"#;
    let run = |host, m| {
        let r = Rules::new(host, "", m);
        let mut ir = request::for_upstream(Responses, Chat, q).unwrap();
        r.prepare(&mut ir, Chat);
        serde_json::from_slice::<Value>(&r.body(
            Chat,
            request::encode_for(&ir, Chat, r),
            Options {
                translated: true,
                ..Default::default()
            },
        ))
        .unwrap()
    };
    assert_eq!(
        run("api.minimax.io", "m")["messages"][0]["content"],
        "<think>why</think>\n\nok"
    );
    assert_eq!(
        run("api.mistral.ai", "m")["messages"][0]["content"][0]["thinking"][0]["text"],
        "why"
    );
    assert_eq!(
        run("api.deepseek.com", "m")["messages"][0]["reasoning_content"],
        "why"
    );
    assert_eq!(
        run("127.0.0.1", "gemini-2.5")["extra_body"]["google"]["thinking_config"]["thinking_budget"],
        24576
    );
    for h in [
        "api.minimax.io.example",
        "api.mistral.ai.example",
        "api.deepseek.com.example",
        "generativelanguage.googleapis.com.example",
    ] {
        assert_eq!(
            run(h, "deepseek")["messages"][0]["reasoning_content"],
            "why"
        );
        let v = run(h, "ordinary-gemini");
        assert!(v.get("extra_body").is_none());
        assert_eq!(v["messages"][0], json!({"role":"assistant","content":"ok"}));
    }
}

#[test]
fn google_signed_and_unsigned_steps_are_distinct() {
    let id = signature::signed_id("call_a", "opaque!", false);
    let q = json!({"messages":[{"tool_calls":[{"id":id},{"id":"b"}]},{"tool_call_id":id},{"tool_calls":[{"id":"c"}]}]});
    let run = |h| {
        serde_json::from_slice::<Value>(
            &Rules::new(h, "", "gemini").signatures(q.to_string().into_bytes(), |_| None),
        )
        .unwrap()
    };
    let v = run("generativelanguage.googleapis.com");
    let t = &v["messages"];
    assert_eq!(
        t[0]["tool_calls"][0]["extra_content"]["google"]["thought_signature"],
        "opaque!"
    );
    assert_eq!(t[1]["tool_call_id"], "call_a");
    assert!(t[0]["tool_calls"][1].get("extra_content").is_none());
    assert_eq!(
        t[2]["tool_calls"][0]["extra_content"]["google"]["thought_signature"],
        signature::SKIP
    );
    assert!(
        !run("generativelanguage.googleapis.com.example")
            .to_string()
            .contains("extra_content")
    );
}
