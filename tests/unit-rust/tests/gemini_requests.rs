use moepie_protocol::{
    Protocol::{self, *},
    gemini, request, signature,
};
use serde_json::{Value, json};

fn encode(source: Protocol, dest: Protocol, raw: &str, model: &str) -> Value {
    let mut r = request::for_upstream(source, dest, raw.as_bytes()).unwrap();
    if dest == Gemini {
        gemini::restore(&mut r, |_| None);
    }
    serde_json::from_slice(&request::upstream(&r, dest, model)).unwrap()
}

#[test]
fn thinking_budget_boundaries_select_the_expected_effort() {
    for (budget, effort) in [
        (4096, "low"),
        (4097, "medium"),
        (12000, "medium"),
        (12001, "high"),
        (24000, "high"),
        (24001, "xhigh"),
    ] {
        let v = json!({"contents":[{"role":"user","parts":[{"text":"go"}]}],"generationConfig":{"thinkingConfig":{"thinkingBudget":budget}}});
        let req = request::for_upstream(Gemini, Chat, v.to_string().as_bytes()).unwrap();
        assert_eq!(req.effort.as_deref(), Some(effort), "budget {budget}");
    }
}

#[test]
fn native_bytes_and_owned_keys() {
    let input=br#"{ "contents" : [{"parts":[{"functionCall":{"name":"a","args":{"x_y": 1.50}}}]}], "labels":{"a_b":true} }"#;
    assert_eq!(gemini::native(input).unwrap(), input);
    let raw=br#"{"stream":true,"model":"x","contents":[{"parts":[{"function_call":{"name":"a","id":"n","args":{"x_y": 1.50}}},{"inline_data":{"mime_type":"image/png","data":"-_8"}}]},{"parts":[{"function_response":{"id":"n","response":{"a_b":true}}},{"functionResponse":{"id":"orphan"}}]}],"tools":[{"function_declarations":[{"parameters_json_schema":{"my_arg":{}}}]}]}"#;
    let fixed = String::from_utf8(gemini::native(raw).unwrap()).unwrap();
    assert!(fixed.contains(r#""x_y": 1.50"#));
    let v: Value = serde_json::from_str(&fixed).unwrap();
    assert!(v.get("stream").is_none() && v.get("model").is_none());
    assert_eq!(
        v["contents"][0]["parts"][1]["inlineData"],
        json!({"mimeType":"image/png","data":"+/8="})
    );
    let r = &v["contents"][1]["parts"];
    assert_eq!(
        r[0]["functionResponse"],
        json!({"id":"n","name":"a","response":{"a_b":true}})
    );
    assert_eq!(r[1]["functionResponse"]["name"], "tool");
    assert!(v["tools"][0]["functionDeclarations"][0]["parametersJsonSchema"]["my_arg"].is_object());
}

#[test]
fn issuer_is_checked_in_both_directions() {
    let g = r#"{"contents":[{"role":"model","parts":[{"thought":true,"text":"private","thoughtSignature":"only-google"},{"text":"visible"}]}]}"#;
    let v = encode(Gemini, Messages, g, "claude-4");
    assert_eq!(v["messages"][0]["content"].as_array().unwrap().len(), 1);
    assert!(!v.to_string().contains("only-google"));
    let a = r#"{"messages":[{"role":"assistant","content":[{"type":"thinking","thinking":"x","signature":"only-claude"},{"type":"tool_use","id":"c","name":"go","input":{}}]}]}"#;
    let mut r = request::parse(Messages, a.as_bytes()).unwrap();
    r.turns[0].parts[1].signature = Some(moepie_protocol::ir::Opaque {
        issuer: "anthropic".into(),
        data: "only-claude".into(),
    });
    let s = String::from_utf8(request::upstream(&r, Gemini, "m")).unwrap();
    assert!(!s.contains("only-claude") && s.contains(signature::SKIP));
}

#[test]
fn idless_calls_pair_fifo_and_reserve_future_ids() {
    let raw = r#"{"contents":[{"role":"model","parts":[{"functionCall":{"name":"a","args":{"z":9223372036854775808123,"a":1.50}}},{"functionCall":{"name":"a"}}]},{"parts":[{"functionResponse":{"name":"a","response":{"output":"one"}}},{"functionResponse":{"name":"a","response":{"output":"two"}}}]},{"role":"model","parts":[{"functionCall":{"id":"call_g_1","name":"b"}}]},{"parts":[{"functionResponse":{"name":"b","id":"call_g_4"}}]}]}"#;
    let v = encode(Gemini, Chat, raw, "m");
    let c = &v["messages"][0]["tool_calls"];
    assert_eq!(
        c[0]["function"]["arguments"],
        r#"{"z":9223372036854775808123,"a":1.50}"#
    );
    for (i, text) in ["one", "two"].iter().enumerate() {
        let id = format!("call_g_{}", i + 2);
        assert_eq!(c[i]["id"], id);
        assert_eq!(v["messages"][i + 1]["tool_call_id"], id);
        assert_eq!(v["messages"][i + 1]["content"], *text);
    }
    let mut longer: Value = serde_json::from_str(raw).unwrap();
    longer["contents"]
        .as_array_mut()
        .unwrap()
        .push(json!({"parts":[{"text":"more"}]}));
    assert_eq!(
        encode(Gemini, Responses, &longer.to_string(), "m")["input"][0]["call_id"],
        c[0]["id"]
    );
}

#[test]
fn call_history_restores_signatures_and_missing_answers() {
    let raw = r#"{"messages":[{"role":"assistant","tool_calls":[{"id":"a__ts4__c2ln","function":{"name":"1go","arguments":"{\"z\":1.50,\"a\":9223372036854775808123}"}},{"id":"b","function":{"name":"b"}}]},{"role":"tool","tool_call_id":"a__ts4__c2ln","content":"x"},{"role":"user","content":"next"}]}"#;
    let mut r = request::parse(Chat, raw.as_bytes()).unwrap();
    gemini::restore(&mut r, |_| None);
    let body = String::from_utf8(request::upstream(&r, Gemini, "gemini-3-pro")).unwrap();
    assert!(body.contains(r#"{"z":1.50,"a":9223372036854775808123}"#));
    let v: Value = serde_json::from_str(&body).unwrap();
    let t = &v["contents"];
    assert_eq!(
        t[0]["parts"][0]["text"],
        "[Continuing from previous AI thoughts...]"
    );
    assert_eq!(t[1]["parts"][0]["functionCall"]["name"], "_x_1go");
    assert_eq!(t[1]["parts"][0]["thoughtSignature"], "c2ln");
    assert!(t[1]["parts"][1]["thoughtSignature"].is_null());
    assert_eq!(t[2]["parts"][0]["functionResponse"]["id"], "b");
    assert_eq!(t[2]["parts"][1]["functionResponse"]["id"], "a");
    assert_eq!(t[3]["parts"][0]["text"], "next");
    let unsigned = encode(Chat, Gemini, &raw.replace("__ts4__c2ln", "__ts4__c2l"), "m");
    assert_eq!(
        unsigned["contents"][1]["parts"][0]["thoughtSignature"],
        signature::SKIP
    );
}

#[test]
fn partial_batches_keep_the_source_order() {
    let a = r#"{"messages":[{"role":"assistant","content":[{"type":"tool_use","id":"a","name":"aa"},{"type":"tool_use","id":"b","name":"bb"}]},{"role":"user","content":[{"type":"tool_result","tool_use_id":"a","content":"real","is_error":true}]}]}"#;
    let r = r#"{"input":[{"type":"function_call","call_id":"a","name":"aa"},{"type":"function_call","call_id":"b","name":"bb"},{"type":"function_call_output","call_id":"a","output":"real"}]}"#;
    for (src, raw, first) in [(Messages, a, 1), (Responses, r, 0)] {
        let body = encode(src, Gemini, raw, "m");
        let results = &body["contents"][2]["parts"];
        assert_eq!(results.as_array().unwrap().len(), 2);
        let real = &results[first]["functionResponse"];
        assert_eq!(real["id"], "a");
        assert_eq!(
            real["response"][if src == Messages { "error" } else { "output" }],
            "real"
        );
        let absent = &results[1 - first]["functionResponse"];
        assert_eq!(absent["id"], "b");
        assert_eq!(
            absent["response"],
            json!({"output":"[The result of this tool call is unavailable: the turn was interrupted.]"})
        );
    }
}

#[test]
fn late_results_and_orphans_retain_their_ids() {
    let body = encode(
        Messages,
        Gemini,
        r#"{"messages":[{"role":"tool","content":[{"type":"image"},{"type":"text","text":"start"}]},{"role":"assistant","content":[{"type":"tool_use","id":"a","name":"now"}]},{"role":"user","content":"wait"},{"role":"user","content":[{"type":"text","text":"after"},{"type":"tool_result","tool_use_id":"orphan","content":"lost"},{"type":"tool_result","tool_use_id":"a","content":"real"}]}]}"#,
        "m",
    );
    let c = &body["contents"];
    assert_eq!(c[0]["parts"], json!([{"text":"start"}]));
    assert_eq!(c[2]["parts"], json!([{"text":"wait"}]));
    assert_eq!(
        c[3]["parts"],
        json!([{"functionResponse":{"name":"tool","id":"orphan","response":{"output":"lost"}}},{"functionResponse":{"name":"now","id":"a","response":{"output":"real"}}}])
    );
    assert_eq!(c[4]["parts"], json!([{"text":"after"}]));
    for v in [json!({"temperature":"1"}), json!({"max_tokens":100.0})] {
        let mut q = v;
        q["messages"] = json!([]);
        assert!(request::for_upstream(Messages, Gemini, q.to_string().as_bytes()).is_err());
    }
}

#[test]
fn split_function_responses_stay_in_their_batch() {
    let raw = r#"{"contents":[{"role":"model","parts":[{"functionCall":{"id":"a","name":"now"}},{"functionCall":{"id":"b","name":"now"}}]},{"parts":[{"functionResponse":{"name":"now","id":"b","response":{"output":"two"}}}]},{"parts":[{"functionResponse":{"name":"now","id":"a","response":{"output":"one"}}}]}]}"#;
    let calls = encode(Gemini, Chat, raw, "m");
    assert_eq!(
        calls["messages"][1],
        json!({"role":"tool","tool_call_id":"a","content":"one"})
    );
    assert_eq!(
        calls["messages"][2],
        json!({"role":"tool","tool_call_id":"b","content":"two"})
    );
    let late = raw.replace(
        r#"},{"parts":[{"functionResponse"#,
        r#"},{"parts":[{"text":"wait"}]},{"parts":[{"functionResponse"#,
    );
    let calls = encode(Gemini, Responses, &late, "m");
    assert_eq!(calls["input"].as_array().unwrap().len(), 6);
    assert_eq!(calls["input"][3]["output"], "two");
    assert_eq!(calls["input"][5]["output"], "one");
}

#[test]
fn result_json_and_image_follow_the_call() {
    let raw = r#"{"contents":[{"role":"model","parts":[{"functionCall":{"id":"a","name":"shot"}},{"functionCall":{"id":"b","name":"next"}}]},{"parts":[{"functionResponse":{"name":"shot","id":"a","response":{"z": 1.50, "id":987654321098765432101},"parts":[{"inlineData":{"mimeType":"image/png","data":"AQID"}},{"text":"alt"},{"text":"private","thought":true}]}}]},{"parts":[{"text":"go"}]}]}"#;
    let result = "{\"z\":1.50,\"id\":987654321098765432101}\n\nalt";
    let chat = encode(Gemini, Chat, raw, "m");
    let m = &chat["messages"];
    assert_eq!(m.as_array().unwrap().len(), 4);
    assert!(m[1]["content"].as_str().unwrap().starts_with(result));
    assert_eq!(
        m[3]["content"][1]["image_url"]["url"],
        "data:image/png;base64,AQID"
    );
    assert_eq!(
        m[3]["content"][0]["text"],
        "[From the result of shot (tool call a):]"
    );
    assert_eq!(m[3]["content"][2]["text"], "go");
    let resp = encode(Gemini, Responses, raw, "m");
    assert_eq!(resp["input"][2]["output"][0]["text"], result);
    let msg = encode(Gemini, Messages, raw, "m");
    assert!(!msg.to_string().contains("private"));
    assert_eq!(
        msg["messages"][1]["content"][0]["content"][1]["source"]["data"],
        "AQID"
    );
    let req=br#"{"contents":[{"parts":[{"text":"ping"}]},{"role":"model","parts":[{"functionCall":{"name":"now","args":{"n": 1}}}]},{"parts":[{"functionResponse":{"name":"now","response":{"result": "done"}}}]}]}"#;
    assert_eq!(request::gemini::estimate(req), Some(8));
}

#[test]
fn compact_result_text_keeps_numbers_order_and_literal_strings() {
    let template = r#"{"contents":[{"role":"model","parts":[{"functionCall":{"id":"a","name":"now","args":{"z": 1.50, "a":"\u4f60"}}}]},{"parts":[{"functionResponse":{"name":"now","id":"a","response":RESULT}}]}]}"#;
    for (result, expected) in [
        (
            r#"{ "z": 1.50, "\u952e": [987654321098765432101, "beta \u4f60\u597d", {"a": -1.230e+02}] }"#,
            r#"{"z":1.50,"键":[987654321098765432101,"beta 你好",{"a":-1.230e+02}]}"#,
        ),
        (
            r#"{"output":["\ud83e\udeb6", "\\u1234", "a  b\"\n", true, null]}"#,
            r#"["🪶","\\u1234","a  b\"\n",true,null]"#,
        ),
        (
            r#"{"error":{"result": "beta \u4f60\u597d"}}"#,
            r#"{"result":"beta 你好"}"#,
        ),
        (r#"{"output": "{  \"n\": 1 }"}"#, r#"{  "n": 1 }"#),
    ] {
        let body = template.replace("RESULT", result);
        let chat = encode(Gemini, Chat, &body, "m");
        assert_eq!(
            chat["messages"][0]["tool_calls"][0]["function"]["arguments"],
            r#"{"z": 1.50, "a":"\u4f60"}"#
        );
        assert_eq!(chat["messages"][1]["content"], expected);
        let responses = encode(Gemini, Responses, &body, "m");
        assert_eq!(responses["input"][1]["output"], expected);
        let messages = encode(Gemini, Messages, &body, "m");
        assert_eq!(messages["messages"][1]["content"][0]["content"], expected);
    }
}

#[test]
fn partial_outputs_precede_user_commentary() {
    let body = encode(
        Gemini,
        Responses,
        r#"{"contents":[{"role":"model","parts":[{"functionCall":{"id":"a","name":"a"}},{"functionCall":{"id":"b","name":"b"}}]},{"parts":[{"text":"hold"},{"functionResponse":{"id":"b","name":"b","response":{"output":"ok"}}}]}]}"#,
        "m",
    );
    assert_eq!(body["input"][2]["call_id"], "a");
    assert_eq!(body["input"][3]["content"][0]["text"], "hold");
    assert_eq!(body["input"][4]["output"], "ok");
}

#[test]
fn silent_model_joins_the_next_user_run_only() {
    let g = r#"{"contents":[{"parts":[{"text":"a"}]},{"parts":[{"text":"b"}]},{"role":"model","parts":[{"thought":true,"text":"private","thoughtSignature":"c2ln"}]},{"parts":[{"text":"c"}]},{"parts":[{"text":"d"}]},{"role":"model","parts":[{"text":"answer"}]},{"parts":[{"text":"e"}]},{"parts":[{"text":"f"}]}]}"#;
    assert_eq!(
        encode(Gemini, Chat, g, "m")["messages"],
        json!([
            {"role":"user","content":"a"},{"role":"user","content":"b\n\nc\n\nd"},
            {"role":"assistant","content":"answer"},{"role":"user","content":"e"},{"role":"user","content":"f"}
        ])
    );
}

#[test]
fn an_orphan_cannot_displace_a_real_result() {
    let g = r#"{"contents":[{"role":"model","parts":[{"functionCall":{"id":"a","name":"go"}}]},{"parts":[{"functionResponse":{"id":"ghost","response":{"output":"lost"}}},{"text":"next"},{"functionResponse":{"id":"a","response":{"output":"real"}}}]}]}"#;
    let chat = encode(Gemini, Chat, g, "m");
    assert_eq!(
        chat["messages"][1],
        json!({"role":"tool","tool_call_id":"a","content":"real"})
    );
    assert_eq!(chat["messages"][2]["content"], "lost");
    assert_eq!(chat["messages"][3]["content"], "next");
    let m = encode(Gemini, Messages, g, "m");
    let parts = &m["messages"][1]["content"];
    assert_eq!(parts[0]["tool_use_id"], "a");
    assert_eq!(parts[0]["content"], "real");
    assert_eq!(parts[1]["text"], "lost");
    assert_eq!(parts[2]["text"], "next");
}

#[test]
fn function_result_files_and_detached_images() {
    let g = r#"{"contents":[{"parts":[{"functionResponse":{"id":"ghost","response":{"output":"lost"},"parts":[{"fileData":{"mimeType":"image/png","fileUri":"https://example.invalid/i"}},{"inlineData":{"mimeType":"application/pdf","data":"cGRm"}}]}}]}]}"#;
    let v = encode(Gemini, Chat, g, "m");
    assert_eq!(
        v["messages"][0],
        json!({"role":"user","content":[{"type":"text","text":"lost"},{"type":"image_url","image_url":{"url":"https://example.invalid/i"}}]})
    );
    assert!(v["messages"][1].to_string().contains("application/pdf"));
    assert!(!v.to_string().contains("cGRm"));
    let v = encode(Gemini, Gemini, g, "m");
    assert_eq!(
        v["contents"][0]["parts"][1]["fileData"]["fileUri"],
        "https://example.invalid/i"
    );
    assert_eq!(
        v["contents"][1]["parts"][0]["inlineData"],
        json!({"mimeType":"application/pdf","data":"cGRm"})
    );
}

#[test]
fn no_duplicate_answer_or_image_and_reissued_id_can_be_answered() {
    let g = r#"{"contents":[{"parts":[{"text":"go"}]},{"role":"model","parts":[{"functionCall":{"name":"read","id":"a"}}]},{"parts":[{"functionResponse":{"id":"a","response":{"output":"first"}}},{"functionResponse":{"id":"a","response":{"output":"duplicate"},"parts":[{"inlineData":{"mimeType":"image/png","data":"bG9zdA=="}}]}}]},{"role":"model","parts":[{"functionCall":{"name":"read","id":"a"}}]},{"parts":[{"text":"next"},{"functionResponse":{"id":"a","response":{"output":"second"},"parts":[{"inlineData":{"mimeType":"image/png","data":"a2VwdA=="}}]}}]}]}"#;
    let v = encode(Gemini, Gemini, g, "m");
    let c = v["contents"].as_array().unwrap();
    assert_eq!(c.len(), 6);
    assert_eq!(c[0]["parts"][0]["text"], "go");
    assert_eq!(
        c[2]["parts"],
        json!([{"functionResponse":{"id":"a","name":"read","response":{"output":"first"}}}])
    );
    assert_eq!(
        c[4]["parts"],
        json!([{"functionResponse":{"id":"a","name":"read","response":{"output":"second"}}},{"inlineData":{"mimeType":"image/png","data":"a2VwdA=="}}])
    );
    assert_eq!(c[5], json!({"role":"user","parts":[{"text":"next"}]}));
}

#[test]
fn continuation_is_specific_to_gemini() {
    for (sys, expected) in [
        ("ordinary", "Continue."),
        (
            "You are a context summarization agent.",
            "Write the summary of the conversation above that the system prompt asks for.",
        ),
    ] {
        let g = json!({"systemInstruction":{"parts":[{"text":sys}]},"contents":[{"role":"model","parts":[{"text":"earlier"}]}]}).to_string();
        let v = encode(Gemini, Gemini, &g, "m");
        assert_eq!(
            v["contents"],
            json!([{"role":"user","parts":[{"text":"[Continuing from previous AI thoughts...]"}]},{"role":"model","parts":[{"text":"earlier"}]},{"role":"user","parts":[{"text":expected}]}])
        );
        for dest in [Chat, Responses, Messages] {
            let v = encode(Gemini, dest, &g, "m").to_string();
            assert!(!v.contains("Continuing from previous AI thoughts") && !v.contains(expected));
            assert!(v.contains("earlier"));
        }
    }
}

#[test]
fn structured_output_and_declarations_keep_user_properties() {
    let schema = json!({"type":"object","properties":{"nullable":{"type":["string","null"]},"example":true,"x-place":false},"additionalProperties":false});
    let chat = json!({"messages":[],"tools":[{"type":"function","function":{"name":"read","parameters":schema}}],"response_format":{"type":"json_schema","json_schema":{"name":"answer","schema":schema}}});
    let v = encode(Chat, Gemini, &chat.to_string(), "gemini-3-pro");
    assert_eq!(
        v["tools"][0]["functionDeclarations"][0]["parametersJsonSchema"],
        schema
    );
    assert_eq!(v["generationConfig"]["responseJsonSchema"], schema);
    assert_eq!(
        v["generationConfig"]["responseMimeType"],
        "application/json"
    );
    let g = json!({"contents":[],"generationConfig":{"responseMimeType":"application/json","responseSchema":{"type":"OBJECT","properties":{"x_place":{"type":["STRING","NULL"],"nullable":true}},"propertyOrdering":["x_place"]}}});
    let v = encode(Gemini, Chat, &g.to_string(), "m");
    assert_eq!(
        v["response_format"]["json_schema"]["schema"],
        json!({"type":"object","properties":{"x_place":{"type":["string","null"],"x-nullable":true}}})
    );
    assert!(
        v["messages"][0]["content"]
            .as_str()
            .unwrap()
            .contains("Respond with a single JSON value")
    );
}

#[test]
fn tools_and_generation_config() {
    let raw = r#"{"contents":[],"generation_config":{"top_k":40,"seed":42,"candidate_count":2,"response_modalities":["TEXT"],"temperature":0.4,"image_config":{"aspect_ratio":"4:3"},"speech_config":{"voice_config":{"prebuilt_voice_config":{"voice_name":"A"}}}},"tools":[{"url_context":{}},{"codeExecution":{}}]}"#;
    let v = encode(Gemini, Gemini, raw, "gemini-3-pro");
    assert_eq!(v["tools"], json!([{"urlContext":{}},{"codeExecution":{}}]));
    assert_eq!(
        v["generationConfig"],
        json!({"topK":40,"seed":42,"responseModalities":["TEXT"],"temperature":0.4,"imageConfig":{"aspectRatio":"4:3"},"speechConfig":{"voiceConfig":{"prebuiltVoiceConfig":{"voiceName":"A"}}}})
    );
    let v = encode(Gemini, Gemini, raw, "gemini-3-image-preview");
    assert_eq!(
        v["generationConfig"]["responseModalities"],
        json!(["TEXT", "IMAGE"])
    );
    let chat = r#"{"messages":[],"tools":[{"googleSearch":{}},{"type":"url_context"},{"code_execution":{}},{"type":"function","function":{"name":"bash","parameters":{"type":"object"}}}]}"#;
    let req = request::parse(Chat, chat.as_bytes()).unwrap();
    assert!(req.web_search);
    assert_eq!(
        req.google_tools,
        vec![json!({"urlContext":{}}), json!({"codeExecution":{}})]
    );
    assert_eq!(req.tools[0].name, "bash");
    let v = encode(Chat, Gemini, chat, "gemini-3-pro");
    assert_eq!(
        v["tools"],
        json!([{"functionDeclarations":[{"name":"bash","parametersJsonSchema":{"type":"object"}}]}])
    );
}

#[test]
fn custom_history_search_and_detached_text() {
    let q = r#"{"messages":[{"role":"user","content":"hi"},{"role":"assistant","tool_calls":[{"type":"custom","id":"c","custom":{"name":"patch","input":"raw\nline"}}]},{"role":"tool","tool_call_id":"c","content":"done"}],"tools":[{"type":"custom","custom":{"name":"patch"}}],"tool_choice":{"type":"custom","custom":{"name":"patch"}}}"#;
    let v = encode(Chat, Gemini, q, "gemini-3-pro");
    assert_eq!(v["tools"][0]["functionDeclarations"][0]["name"], "patch");
    assert_eq!(
        v["toolConfig"]["functionCallingConfig"],
        json!({"mode":"ANY","allowedFunctionNames":["patch"]})
    );
    assert_eq!(
        v["contents"][1]["parts"][0]["functionCall"],
        json!({"id":"c","name":"patch","args":{"input":"raw\nline"}})
    );
    let q = r#"{"messages":[{"role":"assistant","content":[{"type":"tool_use","id":"t","name":"a","input":"{\"n\":1}"}]}]}"#;
    let v = encode(Messages, Gemini, q, "m");
    assert_eq!(
        v["contents"][1]["parts"][0]["functionCall"]["args"],
        json!({"n":1})
    );
    for (src, q) in [
        (
            Responses,
            r#"{"input":"hi","tools":[{"type":"web_search"}]}"#,
        ),
        (Gemini, r#"{"contents":[],"tools":[{"googleSearch":{}}]}"#),
    ] {
        assert_eq!(
            encode(src, Gemini, q, "m")["tools"],
            json!([{"googleSearch":{}}])
        );
    }
    let q = r#"{"contents":[{"role":"model","parts":[{"functionCall":{"id":"a","name":"go"}}]},{"parts":[{"functionResponse":{"id":"a","response":{"output":"ok"}}},{"text":"next"},{"functionResponse":{"id":"ghost","response":{"output":"lost"}}}]}]}"#;
    let m = encode(Gemini, Messages, q, "m");
    let blocks = &m["messages"][1]["content"];
    assert_eq!(blocks[0]["tool_use_id"], "a");
    assert_eq!(blocks[1]["text"], "next");
    assert_eq!(blocks[2]["text"], "lost");
}

#[test]
fn schema_keywords_and_allowed_names() {
    let defs = json!([{"functionDeclarations":[{"name":"a","parameters":{"type":"OBJECT","properties":{"example":{"type":"STRING","nullable":true,"example":"e"}},"propertyOrdering":["example"]}},{"name":"secret"}]},{"functionDeclarations":[{"name":"b"}]}]);
    for (mode, allowed, count, choice) in [
        ("ANY", json!(["a", "b"]), 2, "required"),
        ("ANY", json!(["a"]), 1, "named"),
        ("ANY", json!([]), 3, "required"),
        ("VALIDATED", json!(["a", "b"]), 2, "auto"),
        ("VALIDATED", json!(["a"]), 1, "auto"),
        ("VALIDATED", json!([]), 3, "auto"),
        ("AUTO", json!(["a"]), 3, "auto"),
        ("NONE", json!(["a"]), 3, "none"),
    ] {
        let raw=json!({"tools":defs,"toolConfig":{"functionCallingConfig":{"allowedFunctionNames":allowed,"mode":mode}}}).to_string();
        for dest in [Chat, Responses, Messages, Gemini] {
            let v = encode(Gemini, dest, &raw, "m");
            let names = if dest == Gemini {
                &v["tools"][0]["functionDeclarations"]
            } else {
                &v["tools"]
            };
            assert_eq!(
                names.as_array().map_or(0, Vec::len),
                if mode == "NONE" && dest == Gemini {
                    0
                } else {
                    count
                }
            );
            if count < 3 {
                assert!(!v.to_string().contains("secret"));
            }
            if dest == Chat {
                let c = &v["tool_choice"];
                if choice == "named" {
                    assert_eq!(c["function"]["name"], "a");
                } else {
                    assert_eq!(c, choice);
                }
                assert_eq!(
                    names[0]["function"]["parameters"],
                    json!({"type":"object","properties":{"example":{"type":"string","x-nullable":true}}})
                );
            }
        }
    }
}

#[test]
fn gemini_effort_and_sampling_reach_chat() {
    for (thinking, expected) in [
        (json!({"thinkingLevel":"high","thinkingBudget":512}), "high"),
        (json!({"thinking_level":"LOW"}), "low"),
        (json!({"thinkingBudget":512}), "low"),
        (json!({"thinking_budget":32768}), "xhigh"),
        (json!({"thinkingBudget":-1}), "medium"),
        (json!({"thinkingBudget":0}), ""),
        (json!({"includeThoughts":true}), ""),
        (json!({"thinkingLevel":"future"}), ""),
    ] {
        let q = json!({"systemInstruction":{"parts":[{"text":"brief"}]},"contents":[{"parts":[{"text":"go"}]}],"generationConfig":{"thinkingConfig":thinking,"maxOutputTokens":100,"temperature":0.4,"topP":0.8,"stopSequences":["halt"]}});
        let v = encode(Gemini, Chat, &q.to_string(), "m");
        assert_eq!(v["reasoning_effort"].as_str().unwrap_or_default(), expected);
        assert_eq!(v["messages"][0], json!({"role":"system","content":"brief"}));
        assert_eq!(v["max_tokens"], 100);
        assert_eq!(v["temperature"], 0.4);
        assert_eq!(v["top_p"], 0.8);
        assert_eq!(v["stop"], json!(["halt"]));
    }
}

#[test]
fn system_and_result_media_stay_in_their_slots() {
    let raw = br#"{"systemInstruction":{"parts":[{"inlineData":{"mimeType":"image/png","data":"-_8"}}]},"contents":[{"parts":[{"inline_data":{"mime_type":"application/pdf","data":"_w"}},{"file_data":{"mime_type":"audio/wav","file_uri":"gs://example.invalid/a.wav"}}]}]}"#;
    let v: Value = serde_json::from_slice(&gemini::native(raw).unwrap()).unwrap();
    assert_eq!(
        v["systemInstruction"]["parts"][0]["inlineData"]["data"],
        "+/8="
    );
    assert_eq!(v["contents"][0]["parts"][0]["inlineData"]["data"], "/w==");
    let c = encode(Gemini, Chat, std::str::from_utf8(raw).unwrap(), "m");
    let text = c["messages"][0]["content"].as_str().unwrap();
    assert!(
        text.contains("[attachment application/pdf]") && text.contains("[attachment audio/wav")
    );
    assert!(!c.to_string().contains("image_url"));
    let q = json!({"messages":[{"role":"user","content":[{"type":"input_audio","input_audio":{"format":"mp3","data":"YWJj"}}]}, {"role":"assistant","tool_calls":[{"id":"c","function":{"name":"record"}}]}, {"role":"tool","tool_call_id":"c","content":[{"type":"text","text":"ok"},{"type":"input_audio","input_audio":{"format":"wav","data":"cWVy"}}]}],"tool_choice":"none"});
    let v = encode(Chat, Gemini, &q.to_string(), "m");
    assert_eq!(
        v["contents"][0]["parts"][0]["inlineData"],
        json!({"mimeType":"audio/mp3","data":"YWJj"})
    );
    let p = &v["contents"][2]["parts"];
    assert_eq!(p[0]["functionResponse"]["id"], "c");
    assert_eq!(
        p[1]["inlineData"],
        json!({"mimeType":"audio/wav","data":"cWVy"})
    );
    assert!(v.get("tools").is_none() && v.get("toolConfig").is_none());
}

#[test]
fn levels_and_budgets() {
    for (model, effort, value) in [
        ("gemini-3.8-flash", "medium", json!("medium")),
        ("gemini-3-pro", "medium", json!("high")),
        ("gemini-4-argon", "low", json!("low")),
        ("models/gemini-4-argon", "medium", json!("medium")),
        ("gemini-10-pro", "high", json!("high")),
        ("gemini-2.5-pro", "none", json!(128)),
        ("gemini-2.5-flash", "none", json!(0)),
        ("gemini-2.5-flash", "high", json!(24000)),
        ("gemini-flash-latest", "low", json!(4096)),
        ("argon-gemini-3", "medium", json!(10000)),
        ("gemma-3-27b-it", "xhigh", json!(32000)),
    ] {
        for (src, raw) in [
            (Chat, json!({"messages":[],"reasoning_effort":effort})),
            (
                Responses,
                json!({"input":"a","reasoning":{"effort":effort}}),
            ),
        ] {
            let v = encode(src, Gemini, &raw.to_string(), model);
            let field = if value.is_string() {
                "thinkingLevel"
            } else {
                "thinkingBudget"
            };
            let mut want = json!({(field):value});
            if effort != "none" {
                want["includeThoughts"] = true.into();
            }
            assert_eq!(
                v["generationConfig"]["thinkingConfig"], want,
                "{model} {effort}"
            );
        }
    }
}
