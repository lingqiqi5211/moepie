//! Inspect what the real gateway sends for history, generation options and
//! model names shared by otherwise unrelated relays.
use super::super::{C_END, C_HEAD, R_END, R_HEAD};
use super::*;

async fn sent(g: &Gateway, up: &mut Upstream, path: &str, dest: &str, input: Value) -> Value {
    let answer = match dest {
        CHAT => format!("{C_HEAD}{C_END}"),
        RESPONSES => format!("{R_HEAD}{R_END}"),
        MSG => format!("{HEAD}{WHY}{STOP}"),
        _ => unreachable!(),
    };
    let (call, r) = up
        .exchange(g.post(path, &input.to_string()), reply(200, SSE, answer))
        .await;
    assert_eq!(call.uri, dest, "{input}");
    assert_eq!(r.status(), 200);
    r.bytes().await.unwrap();
    serde_json::from_slice(&call.body).unwrap()
}

async fn turns(g: &Gateway, up: &mut Upstream, cases: &mut Cases, dest: &str, model: &str) {
    let mut q = body(MSG, model, true);
    q["messages"] = json!([
        {"role":"user","content":"first"},
        {"role":"user","content":[{"type":"text","text":"second"}]},
        {"role":"assistant","content":"one"},
        {"role":"assistant","content":"two"},
        {"role":"user","content":"go"}
    ]);
    let v = sent(g, up, MSG, dest, q.clone()).await;
    let items = v[if dest == CHAT { "messages" } else { "input" }]
        .as_array()
        .unwrap();
    assert_eq!(items.len(), 5, "{v}");
    for (i, text) in ["first", "second", "one", "two", "go"]
        .into_iter()
        .enumerate()
    {
        assert_eq!(items[i]["role"], q["messages"][i]["role"]);
        let content = &items[i]["content"];
        if dest == CHAT {
            assert_eq!(content, text);
        } else {
            assert_eq!(content.as_array().unwrap().len(), 1);
            assert_eq!(content[0]["text"], text);
        }
    }
    cases.record(format!("Messages adjacent turns to {dest}"));

    q["messages"] = json!([
        {"role":"user","content":"question"}, {"role":"system","content":"initial"},
        {"role":"assistant","content":"answer"}, {"role":"user","content":"before"},
        {"role":"developer","content":"new"}, {"role":"user","content":"after"}
    ]);
    let v = sent(g, up, MSG, dest, q).await;
    let reminder = "<system-reminder>\nnew\n</system-reminder>";
    if dest == CHAT {
        assert_eq!(
            v["messages"],
            json!([
                {"role":"system","content":"initial"}, {"role":"user","content":"question"},
                {"role":"assistant","content":"answer"}, {"role":"user","content":format!("before{reminder}after")}
            ])
        );
    } else {
        assert_eq!(v["instructions"], "initial");
        assert_eq!(v["input"].as_array().unwrap().len(), 3);
        assert_eq!(
            v["input"][2]["content"],
            json!([
                {"type":"input_text","text":"before"},{"type":"input_text","text":reminder},
                {"type":"input_text","text":"after"}
            ])
        );
    }
    cases.record(format!("Messages inline instruction order to {dest}"));
}

async fn split(g: &Gateway, up: &mut Upstream, cases: &mut Cases, dest: &str, model: &str) {
    let mut q = body(MSG, model, true);
    q["messages"] = json!([
        {"role":"user","content":"go"},
        {"role":"assistant","content":[{"type":"tool_use","id":"a","name":"read","input":{}}]},
        {"role":"assistant","content":[{"type":"tool_use","id":"b","name":"list","input":{}}]},
        {"role":"assistant","content":"looking"},
        {"role":"user","content":[{"type":"tool_result","tool_use_id":"b","content":"B"}]},
        {"role":"user","content":[{"type":"tool_result","tool_use_id":"a","content":"A"}]}
    ]);
    let v = sent(g, up, MSG, dest, q).await;
    if dest == CHAT {
        let m = &v["messages"];
        assert_eq!(m.as_array().unwrap().len(), 4, "{v}");
        assert_eq!(m[1]["content"], "looking");
        for (i, (id, text)) in [("a", "A"), ("b", "B")].into_iter().enumerate() {
            assert_eq!(m[1]["tool_calls"][i]["id"], id);
            assert_eq!(
                m[i + 2],
                json!({"role":"tool","tool_call_id":id,"content":text})
            );
        }
    } else {
        let items = &v["input"];
        assert_eq!(items.as_array().unwrap().len(), 6, "{v}");
        assert_eq!(items[1]["call_id"], "a");
        assert_eq!(items[2]["call_id"], "b");
        assert_eq!(items[3]["content"][0]["text"], "looking");
        for (i, (id, text)) in [("b", "B"), ("a", "A")].into_iter().enumerate() {
            assert_eq!(
                items[i + 4],
                json!({"type":"function_call_output","call_id":id,"output":text})
            );
        }
    }
    cases.record(format!("Messages split calls and results to {dest}"));
}

async fn reminder(g: &Gateway, up: &mut Upstream, cases: &mut Cases, dest: &str, model: &str) {
    let mut q = body(MSG, model, true);
    q["messages"] = json!([
        {"role":"user","content":"go"},
        {"role":"assistant","content":[{"type":"tool_use","id":"a","name":"read","input":{}}]},
        {"role":"system","content":"note"},
        {"role":"user","content":[{"type":"tool_result","tool_use_id":"a","content":"ok"},{"type":"text","text":"later"}]}
    ]);
    let v = sent(g, up, MSG, dest, q).await;
    let note = "<system-reminder>\nnote\n</system-reminder>";
    if dest == CHAT {
        let m = &v["messages"];
        assert_eq!(m.as_array().unwrap().len(), 4, "{v}");
        assert_eq!(
            m[2],
            json!({"role":"tool","tool_call_id":"a","content":"ok"})
        );
        assert_eq!(
            m[3],
            json!({"role":"user","content":format!("{note}later")})
        );
    } else {
        let items = &v["input"];
        assert_eq!(items.as_array().unwrap().len(), 5, "{v}");
        assert_eq!(items[2]["content"][0]["text"], note);
        assert_eq!(
            items[3],
            json!({"type":"function_call_output","call_id":"a","output":"ok"})
        );
        assert_eq!(items[4]["content"][0]["text"], "later");
    }
    cases.record(format!(
        "Messages reminder between call and result to {dest}"
    ));
}

async fn optional_fields(
    g: &Gateway,
    up: &mut Upstream,
    cases: &mut Cases,
    dest: &str,
    model: &str,
) {
    for field in [
        "thinking",
        "tool_choice",
        "nontext",
        "content",
        "text",
        "empty",
    ] {
        let mut q = body(MSG, model, true);
        match field {
            "thinking" => q["thinking"] = json!({"type":"future","budget_tokens":8192}),
            "tool_choice" => {
                q["tools"] = json!([{"name":"now","input_schema":{"type":"object"}}]);
                q["tool_choice"] = json!({"type":"future"});
            }
            "nontext" => {
                q["system"] = json!([{"type":"text","text":"pre"}, {"type":"image"}, {"type":"text","text":"post"}])
            }
            "content" => {
                q["messages"] = json!([{"role":"user","content":"first"},{"role":"assistant","content":null},{"role":"user","content":"ping"}])
            }
            "text" => {
                q["messages"][0]["content"] =
                    json!([{"type":"text","text":null},{"type":"text","text":"ping"}])
            }
            "empty" => q["system"] = json!(""),
            _ => unreachable!(),
        }
        let v = sent(g, up, MSG, dest, q).await;
        for key in ["reasoning", "reasoning_effort", "tool_choice"] {
            assert!(v.get(key).is_none(), "{v}");
        }
        if field == "tool_choice" {
            assert_eq!(v["tools"].as_array().unwrap().len(), 1);
        }
        if dest == CHAT {
            let initial = usize::from(field == "nontext");
            if initial > 0 {
                assert_eq!(
                    v["messages"][0],
                    json!({"role":"system","content":"prepost"})
                );
            }
            let text = if field == "content" {
                "first\n\nping"
            } else {
                "ping"
            };
            assert_eq!(v["messages"].as_array().unwrap().len(), initial + 1);
            assert_eq!(
                v["messages"][initial],
                json!({"role":"user","content":text})
            );
        } else {
            assert_eq!(
                v.get("instructions").map(|s| s.as_str().unwrap()),
                (field == "nontext").then_some("prepost")
            );
            let items = v["input"].as_array().unwrap();
            assert_eq!(items.len(), if field == "content" { 2 } else { 1 });
            if field == "content" {
                assert_eq!(items[0]["content"][0]["text"], "first");
            }
            let last = &items.last().unwrap()["content"];
            if field == "text" {
                assert_eq!(last[0]["text"], "");
            }
            assert_eq!(last[usize::from(field == "text")]["text"], "ping");
        }
        cases.record(format!("Messages optional {field} to {dest}"));
    }
}

async fn references(g: &Gateway, up: &mut Upstream, cases: &mut Cases, dest: &str, model: &str) {
    for mixed in [false, true] {
        let mut q = body(MSG, model, true);
        let mut parts = vec![json!({"type":"tool_reference","tool_name":"edit"})];
        let mut expected = "Tool edit is loaded and can be called now.".to_string();
        if mixed {
            parts.insert(0, json!({"type":"text","text":"found"}));
            parts.push(json!({"type":"tool_reference","tool_name":"read"}));
            expected = format!("found\n{expected}\nTool read is loaded and can be called now.");
        }
        q["messages"] = json!([
            {"role":"user","content":"search"},
            {"role":"assistant","content":[{"type":"tool_use","id":"s1","name":"ToolSearch","input":{"q":"e"}}]},
            {"role":"user","content":[{"type":"tool_result","tool_use_id":"s1","content":parts}]}
        ]);
        let v = sent(g, up, MSG, dest, q).await;
        if dest == CHAT {
            assert_eq!(
                v["messages"][2],
                json!({"role":"tool","tool_call_id":"s1","content":expected})
            );
        } else {
            assert_eq!(
                v["input"][2],
                json!({"type":"function_call_output","call_id":"s1","output":expected})
            );
        }
        cases.record(format!("Messages tool references mixed={mixed} to {dest}"));
    }
}

async fn model_names(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    for name in [
        "vendor-claude-opus-5-5",
        "aws.claude-sonnet-5-5",
        "anthropic:claude-x",
    ] {
        let all = format!("all/{name}");
        let v = sent(g, up, CHAT, CHAT, body(CHAT, &all, true)).await;
        assert_eq!(v["model"], name);
        cases.record(format!("Messages selection preserves Chat for {name}"));

        let v = sent(g, up, MSG, MSG, body(MSG, &all, true)).await;
        assert!(v.get("thinking").is_none(), "{v}");
        cases.record(format!("Messages native thinking for {name}"));

        let q = body(RESPONSES, &format!("msg/{name}"), true);
        let v = sent(g, up, RESPONSES, MSG, q).await;
        assert_eq!(v["messages"][0]["content"][0]["cache_control"]["ttl"], "1h");
        cases.record(format!("Messages cache retention for {name}"));
    }
}

async fn generation(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    for path in [CHAT, RESPONSES] {
        for initial in [false, true] {
            let mut q = body(path, CLAUDE, true);
            let format = json!({"type":"json_object"});
            if path == CHAT {
                q["response_format"] = format;
                if initial {
                    q["messages"]
                        .as_array_mut()
                        .unwrap()
                        .insert(0, json!({"role":"system","content":"base"}));
                }
            } else {
                q["text"]["format"] = format;
                if initial {
                    q["instructions"] = "base".into();
                }
            }
            let v = sent(g, up, path, MSG, q).await;
            let prefix = if initial { "base\n\n" } else { "" };
            assert_eq!(v["system"].as_array().unwrap().len(), 1);
            assert_eq!(
                v["system"][0]["text"],
                format!("{prefix}Respond with a single JSON object and nothing else.")
            );
            assert_eq!(v["system"][0]["cache_control"]["type"], "ephemeral");
            assert!(v["output_config"].get("format").is_none());
            cases.record(format!(
                "JSON object from {path} to Messages initial={initial}"
            ));
        }
    }
    for (stop, sequences) in [
        (json!("end"), json!(["end"])),
        (json!(["#", "\nDone"]), json!(["#", "\nDone"])),
    ] {
        let mut q = body(CHAT, CLAUDE, true);
        q["stop"] = stop;
        let v = sent(g, up, CHAT, MSG, q).await;
        assert_eq!(v["stop_sequences"], sequences);
        cases.record(format!("Chat stop {sequences} to Messages"));
    }
}

pub(super) async fn interrupted(g: &Gateway, up: &mut Upstream, cases: &mut Cases, path: &str) {
    // A genuine result can contain exactly the text of the synthetic one.
    const MISSING: &str =
        "[The result of this tool call is unavailable: the turn was interrupted.]";
    let mut q = body(path, CLAUDE, true);
    if path == CHAT {
        q["messages"] = json!([
            {"role":"user","content":"go"},
            {"role":"assistant","tool_calls":[
                {"id":"a","type":"function","function":{"name":"read","arguments":"{}"}},
                {"id":"b","type":"function","function":{"name":"edit","arguments":"{}"}}]},
            {"role":"tool","tool_call_id":"b","content":MISSING}, {"role":"user","content":"next"}
        ]);
    } else {
        q["input"] = json!([
            {"role":"user","content":"go"},
            {"type":"function_call","name":"read","call_id":"a","arguments":"{}"},
            {"type":"function_call","name":"edit","call_id":"b","arguments":"{}"},
            {"type":"function_call_output","call_id":"b","output":MISSING}, {"role":"user","content":"next"}
        ]);
    }
    let v = sent(g, up, path, MSG, q).await;
    let parts = v["messages"][2]["content"].as_array().unwrap();
    assert_eq!(parts.len(), 3);
    for id in ["a", "b"] {
        let b = parts.iter().find(|p| p["tool_use_id"] == id).unwrap();
        assert_eq!(b["content"], MISSING);
        assert_eq!(b.get("is_error"), (id == "a").then_some(&Value::Bool(true)));
    }
    assert_eq!(parts[2]["text"], "next");
    cases.record(format!("Interrupted parallel call from {path} to Messages"));
}

// An orphan between two genuine results must not close the exchange.
// The reference demotes the second real answer to text and invents a failure.
pub(super) async fn mixed_results(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    let mut q = body(MSG, "ch/m", true);
    q["messages"] = json!([
        {"role":"user","content":"go"},
        {"role":"assistant","content":[
            {"type":"tool_use","id":"a","name":"read","input":{}},
            {"type":"tool_use","id":"b","name":"list","input":{}}]},
        {"role":"user","content":[
            {"type":"tool_result","tool_use_id":"a","content":"first"},
            {"type":"tool_result","tool_use_id":"unknown","content":"unmatched"},
            {"type":"tool_result","tool_use_id":"b","content":"second"}]}
    ]);
    let v = sent(g, up, MSG, CHAT, q).await;
    let turns = v["messages"].as_array().unwrap();
    assert_eq!(
        &turns[2..],
        &[
            json!({"role":"tool","tool_call_id":"a","content":"first"}),
            json!({"role":"tool","tool_call_id":"b","content":"second"}),
            json!({"role":"user","content":"unmatched"}),
        ]
    );
    cases.record("Messages retain the real answer after an orphan".into());

    // With leading text, the reference invents a Chat interruption and
    // sends the orphan as a function_call_output to Responses.
    for (dest, model) in [(CHAT, "ch/m"), (RESPONSES, "rs/m")] {
        let mut q = body(MSG, model, true);
        q["messages"] = json!([
            {"role":"user","content":"q"},
            {"role":"assistant","content":[{"type":"tool_use","id":"t1","name":"read","input":{}}]},
            {"role":"user","content":[
                {"type":"text","text":"hey"},
                {"type":"tool_result","tool_use_id":"zz","content":"lost"},
                {"type":"tool_result","tool_use_id":"t1","content":"one"}]}
        ]);
        let v = sent(g, up, MSG, dest, q).await;
        if dest == CHAT {
            let turns = v["messages"].as_array().unwrap();
            assert_eq!(turns[1]["tool_calls"][0]["id"], "t1");
            assert_eq!(
                &turns[2..],
                &[
                    json!({"role":"tool","tool_call_id":"t1","content":"one"}),
                    json!({"role":"user","content":"lost"}),
                    json!({"role":"user","content":"hey"}),
                ]
            );
        } else {
            let items = v["input"].as_array().unwrap();
            assert_eq!(items[1]["type"], "function_call");
            assert_eq!(items[1]["call_id"], "t1");
            assert_eq!(
                &items[2..],
                &[
                    json!({"type":"function_call_output","call_id":"t1","output":"one"}),
                    json!({"type":"message","role":"user","content":[{"type":"input_text","text":"lost"}]}),
                    json!({"type":"message","role":"user","content":[{"type":"input_text","text":"hey"}]}),
                ]
            );
        }
        cases.record(format!("Messages text, orphan, then result to {dest}"));
    }
}

pub(super) async fn shared(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    for (dest, model) in [(CHAT, "ch/m"), (RESPONSES, "rs/m")] {
        turns(g, up, cases, dest, model).await;
        split(g, up, cases, dest, model).await;
        reminder(g, up, cases, dest, model).await;
        optional_fields(g, up, cases, dest, model).await;
        references(g, up, cases, dest, model).await;
    }
    model_names(g, up, cases).await;
    generation(g, up, cases).await;
    interrupted(g, up, cases, CHAT).await;
}
