use super::*;

fn event(value: Value) -> String {
    format!(
        "event: {}\ndata: {value}\n\n",
        value["type"].as_str().unwrap()
    )
}
fn start(i: usize, b: &Value) -> String {
    event(json!({"type":"content_block_start","index":i,"content_block":b}))
}
fn close(i: usize) -> String {
    event(json!({"type":"content_block_stop","index":i}))
}
fn args(i: Option<u64>, s: &str) -> String {
    let mut v =
        json!({"type":"content_block_delta","delta":{"type":"input_json_delta","partial_json":s}});
    if let Some(n) = i {
        v["index"] = n.into();
    }
    event(v)
}
fn tool(i: usize) -> Value {
    json!({"type":"tool_use","id":format!("call_{i}"),"name":"patch","input":{}})
}
fn finish() -> String {
    WHY.replace("end_turn", "tool_use") + STOP
}

fn signed_tool_stream(blocks: &[Value]) -> String {
    let mut answer = HEAD.split("event: content").next().unwrap().to_string();
    for (i, b) in blocks.iter().enumerate() {
        let mut first = b.clone();
        if i == 0 {
            first["signature"] = "".into();
        }
        answer += &start(i, &first);
        if i == 0 {
            for sig in ["opaque+", "/sig=="] {
                answer += &event(
                    json!({"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":sig}}),
                );
            }
        }
        if i == 3 {
            answer += &args(Some(3), "{}")
        }
        answer += &close(i);
    }
    answer += &finish();
    answer
}

pub(super) async fn loop_back(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    let blocks = [
        json!({"type":"thinking","thinking":"Signed text","signature":"opaque+/sig=="}),
        json!({"type":"redacted_thinking","data":"sealed+/=="}),
        json!({"type":"thinking","thinking":"","signature":"no-text"}),
        tool(3),
    ];
    let answer = signed_tool_stream(&blocks);
    for streaming in [true, false] {
        let mut req = json!({"model":CLAUDE,"stream":streaming,"store":false,"instructions":"be brief","reasoning":{"effort":"medium"},"include":["reasoning.encrypted_content"],"input":[{"role":"user","content":"go"}],"tools":[{"type":"function","name":"patch","parameters":{"type":"object"}}]});
        let (_, r) = up
            .exchange(
                g.post(RESPONSES, &req.to_string()),
                reply(200, SSE, answer.clone()),
            )
            .await;
        assert_eq!(r.status(), 200);
        let s = r.text().await.unwrap();
        let mut output: Vec<Value> = if streaming {
            data(&s)
                .iter()
                .filter(|v| v["type"] == "response.output_item.done")
                .map(|v| v["item"].clone())
                .collect()
        } else {
            serde_json::from_str::<Value>(&s).unwrap()["output"]
                .as_array()
                .unwrap()
                .clone()
        };
        assert_eq!(output.len(), 4, "{s}");
        for item in &mut output[..3] {
            assert!(
                item["encrypted_content"]
                    .as_str()
                    .unwrap()
                    .starts_with("magpie-claude1:")
            );
            item.as_object_mut().unwrap().remove("id");
        }
        let input = req["input"].as_array_mut().unwrap();
        input.extend(output);
        input.push(json!({"type":"function_call_output","call_id":"call_3","output":"done"}));
        let (sent, r) = up
            .exchange(
                g.post(RESPONSES, &req.to_string()),
                reply(200, SSE, format!("{HEAD}{WHY}{STOP}")),
            )
            .await;
        assert_eq!(r.status(), 200);
        r.bytes().await.unwrap();
        let v: Value = serde_json::from_slice(&sent.body).unwrap();
        assert_eq!(v["messages"][1]["content"], json!(blocks), "{v}");
        assert_eq!(v["messages"][2]["content"][0]["tool_use_id"], "call_3");
        assert_eq!(v["system"][0]["cache_control"]["ttl"], "1h");
        assert_eq!(v["messages"][2]["content"][0]["cache_control"]["ttl"], "1h");
        req["model"] = "rs/m".into();
        req["input"]
            .as_array_mut()
            .unwrap()
            .push(json!({"type":"reasoning","encrypted_content":"own-sealed","summary":[]}));
        let (sent, r) = up
            .exchange(
                g.post(RESPONSES, &req.to_string()),
                reply(
                    200,
                    SSE,
                    format!("{}{}", super::super::R_HEAD, super::super::R_END),
                ),
            )
            .await;
        r.bytes().await.unwrap();
        let sent = String::from_utf8(sent.body.to_vec()).unwrap();
        assert!(
            !sent.contains("magpie-claude1:")
                && sent.contains("own-sealed")
                && sent.contains("Signed text"),
            "{sent}"
        );
        cases.record(format!(
            "Messages signed, redacted, empty thinking replay and isolation stream={streaming}"
        ));
    }
}

pub(super) async fn after_call(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    for label in ["redacted", "signed", "delta", "visible"] {
        let mut answer = HEAD.split("event: content").next().unwrap().to_string();
        answer += &start(0, &tool(0));
        answer += &args(Some(0), r#"{"x":1}"#);
        answer += &close(0);
        let mut b = json!({"type":"thinking","thinking":"","signature":""});
        match label {
            "redacted" => b = json!({"type":"redacted_thinking","data":"opaque"}),
            "signed" => b["signature"] = "test-sig".into(),
            _ => (),
        }
        answer += &start(1, &b);
        if label == "visible" {
            answer += &event(
                json!({"type":"content_block_delta","index":1,"delta":{"type":"thinking_delta","thinking":"now"}}),
            );
        }
        if matches!(label, "visible" | "delta") {
            answer += &event(
                json!({"type":"content_block_delta","index":1,"delta":{"type":"signature_delta","signature":"test-sig"}}),
            );
        }
        answer += &close(1);
        answer += &finish();
        let req = body(RESPONSES, CLAUDE, true);
        let (_, r) = up
            .exchange(g.post(RESPONSES, &req.to_string()), reply(200, SSE, answer))
            .await;
        assert_eq!(r.status(), 200);
        let text = r.text().await.unwrap();
        let frames = data(&text);
        let last = frames.last().unwrap();
        assert_eq!(last["type"], "response.completed", "{text}");
        let output = last["response"]["output"].as_array().unwrap();
        assert_eq!(output.len(), 2, "{text}");
        assert_eq!(output[0]["call_id"], "call_0");
        assert_eq!(output[0]["name"], "patch");
        assert_eq!(output[0]["arguments"], r#"{"x":1}"#);
        assert_eq!(output[1]["type"], "reasoning");
        assert!(
            output[1]["encrypted_content"]
                .as_str()
                .unwrap()
                .starts_with("magpie-claude1:")
        );
        assert_eq!(
            output[1]["summary"][0]["text"].as_str(),
            (label == "visible").then_some("now")
        );
        cases.record(format!("Messages reasoning after tool {label}"));
    }
}

pub(super) async fn call_ids(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    const ID: &str = "run:0#fixture";
    for streaming in [true, false] {
        let mut ask = body(MSG, "ch/m", streaming);
        let delta = json!({"choices":[{"index":0,"delta":{"tool_calls":[{"id":ID,"index":0,"type":"function","function":{"name":"run","arguments":"{}"}}]},"finish_reason":"tool_calls"}]});
        let answer = format!("data: {delta}\n\ndata: [DONE]\n\n");
        let (_, r) = up
            .exchange(g.post(MSG, &ask.to_string()), reply(200, SSE, answer))
            .await;
        let text = r.text().await.unwrap();
        let call = if streaming {
            data(&text)
                .into_iter()
                .find(|e| e["content_block"]["type"] == "tool_use")
                .unwrap()["content_block"]
                .take()
        } else {
            serde_json::from_str::<Value>(&text).unwrap()["content"][0].take()
        };
        let id = call["id"].as_str().unwrap();
        assert!(
            !id.is_empty()
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        );
        let turns = ask["messages"].as_array_mut().unwrap();
        turns.push(json!({"role":"assistant","content":[call]}));
        turns.push(json!({"role":"user","content":[{"type":"tool_result","tool_use_id":id,"content":"ok"}]}));
        let answer = format!("{}{}", super::super::C_HEAD, super::super::C_END);
        let (next, r) = up
            .exchange(g.post(MSG, &ask.to_string()), reply(200, SSE, answer))
            .await;
        assert_eq!(r.status(), 200);
        r.bytes().await.unwrap();
        let v: Value = serde_json::from_slice(&next.body).unwrap();
        assert_eq!(v["messages"][1]["tool_calls"][0]["id"], ID);
        assert_eq!(v["messages"][2]["tool_call_id"], ID);
        cases.record(format!(
            "Messages restores Chat call IDs stream={streaming}"
        ));
    }
}

struct CallFormat {
    streaming: bool,
    custom: bool,
}

fn calls(text: &str, path: &str, format: CallFormat) -> Vec<String> {
    let CallFormat { streaming, custom } = format;
    let mut args: Vec<String> = vec![];
    let frames = if streaming {
        data(text)
    } else {
        vec![serde_json::from_str(text).unwrap()]
    };
    if path == CHAT {
        for v in frames {
            let calls = &v["choices"][0][if streaming { "delta" } else { "message" }]["tool_calls"];
            for (pos, call) in calls.as_array().into_iter().flatten().enumerate() {
                let i = if streaming {
                    call["index"].as_u64().unwrap() as usize
                } else {
                    pos
                };
                if args.len() == i {
                    assert_eq!(call["type"], if custom { "custom" } else { "function" });
                    args.push(String::new());
                }
                let s = if custom {
                    &call["custom"]["input"]
                } else {
                    &call["function"]["arguments"]
                };
                args[i].push_str(s.as_str().unwrap_or_default());
            }
        }
    } else {
        let r = frames.last().unwrap();
        let r = if streaming { &r["response"] } else { r };
        for item in r["output"].as_array().unwrap() {
            args.push(item["arguments"].as_str().unwrap().to_string());
        }
        if streaming {
            for (i, want) in args.iter().enumerate() {
                let deltas: String = frames
                    .iter()
                    .filter(|v| {
                        v["type"] == "response.function_call_arguments.delta"
                            && v["output_index"] == i
                    })
                    .map(|v| v["delta"].as_str().unwrap())
                    .collect();
                assert_eq!(&deltas, want);
                assert!(
                    frames
                        .iter()
                        .any(|v| v["type"] == "response.function_call_arguments.done"
                            && v["output_index"] == i
                            && v["arguments"] == *want)
                );
            }
        }
    }
    args
}

async fn interleaved(
    g: &Gateway,
    up: &mut Upstream,
    cases: &mut Cases,
    path: &str,
    streaming: bool,
) {
    let ask = || g.post(path, &body(path, "msg/m", streaming).to_string());
    for resume in [true, false] {
        let mut s = start(0, &tool(0)) + &start(1, &tool(1));
        s += &args(Some(0), "{\"a\":");
        s += &args(None, "ambiguous");
        s += &args(Some(1), "{\"b\":");
        s += &args(Some(1), "2}");
        if resume {
            s += &close(1);
            s += &args(Some(1), "closed");
        }
        s += &args(Some(90), "unknown");
        s += &args(if resume { None } else { Some(0) }, "1}");
        s += &close(0);
        if !resume {
            s += &close(1);
        }
        s += &finish();
        let (_, r) = up.exchange(ask(), reply(200, SSE, s)).await;
        assert_eq!(r.status(), 200);
        assert_eq!(
            calls(
                &r.text().await.unwrap(),
                path,
                CallFormat {
                    streaming,
                    custom: false
                }
            ),
            [r#"{"a":1}"#, r#"{"b":2}"#]
        );
        cases.record(format!(
            "Messages indexed arguments {path} stream={streaming} resume={resume}"
        ));
    }
    for mime in [SSE, JSON] {
        let s = if mime == SSE {
            start(0, &tool(0)) + &close(0) + &finish()
        } else {
            json!({"type":"message","content":[tool(0)],"stop_reason":"tool_use"}).to_string()
        };
        let (_, r) = up
            .exchange(
                ask(),
                reply(
                    200,
                    mime,
                    s.replace("\"input\":{}", &format!("\"input\":{EXACT}")),
                ),
            )
            .await;
        assert_eq!(
            calls(
                &r.text().await.unwrap(),
                path,
                CallFormat {
                    streaming,
                    custom: false
                }
            ),
            [EXACT]
        );
        cases.record(format!(
            "Messages inline argument spelling {path} {mime} stream={streaming}"
        ));
    }
}

async fn custom(g: &Gateway, up: &mut Upstream, cases: &mut Cases, streaming: bool) {
    let raw = "apply\n\"a🪶\"";
    let wrapped = json!({"input":raw}).to_string();
    for nested in [true, false] {
        let mut req = body(CHAT, "msg/m", streaming);
        req["tools"] = if nested {
            json!([{"type":"custom","custom":{"name":"patch"}}])
        } else {
            json!([{"type":"custom","name":"patch"}])
        };
        req["messages"].as_array_mut().unwrap().extend([json!({"role":"assistant","tool_calls":[{"id":"c","type":"custom","custom":{"name":"patch","input":raw}}]}),json!({"role":"tool","tool_call_id":"c","content":"ok"})]);
        let answer = start(0, &tool(0))
            + &args(Some(0), &wrapped[..10])
            + &args(Some(0), &wrapped[10..])
            + &close(0)
            + &finish();
        let (sent, r) = up
            .exchange(g.post(CHAT, &req.to_string()), reply(200, SSE, answer))
            .await;
        let v: Value = serde_json::from_slice(&sent.body).unwrap();
        assert_eq!(v["tools"][0]["input_schema"]["required"], json!(["input"]));
        assert_eq!(
            v["messages"][1]["content"][0]["input"],
            json!({"input":raw})
        );
        assert_eq!(
            calls(
                &r.text().await.unwrap(),
                CHAT,
                CallFormat {
                    streaming,
                    custom: nested
                }
            ),
            [if nested { raw } else { wrapped.as_str() }]
        );
        cases.record(format!(
            "Messages custom declaration nested={nested} stream={streaming}"
        ));
    }
}

async fn orphan(g: &Gateway, up: &mut Upstream, cases: &mut Cases, model: &str) {
    let mut req = body(MSG, model, false);
    req["messages"][0]["content"] = json!([{"type":"tool_result","is_error":true,"tool_use_id":"orphan","content":[{"type":"text","text":"failed command"},{"type":"tool_reference","tool_name":"edit"},{"type":"image","source":{"type":"base64","media_type":"image/png","data":"AQID"}}]}]);
    let answer = if model == "ch/m" {
        super::super::C_END.to_owned()
    } else {
        format!("{}{}", super::super::R_HEAD, super::super::R_END)
    };
    let (call, r) = up
        .exchange(g.post(MSG, &req.to_string()), reply(200, SSE, answer))
        .await;
    assert_eq!(r.status(), 200);
    let sent = String::from_utf8(call.body.to_vec()).unwrap();
    let v: Value = serde_json::from_str(&sent).unwrap();
    let turn = &v[if model == "ch/m" { "messages" } else { "input" }][0];
    assert_eq!(turn["role"], "user");
    assert!(!sent.contains("function_call_output") && !sent.contains("orphan"));
    for s in [
        "[Tool error]",
        "failed command",
        "Tool edit is loaded and can be called now.",
        "data:image/png;base64,AQID",
    ] {
        assert!(sent.contains(s), "{sent}");
    }
    cases.record(format!("Messages orphan error result with image {model}"));
}

async fn mixed(g: &Gateway, up: &mut Upstream, cases: &mut Cases, model: &str) {
    use std::time::Duration;
    use tokio::time::timeout;

    let first = r#"{"hint":"}","x":"#;
    let (begin, rest, end) = if model == "ch/m" {
        let frame = |v: Value| format!("data: {}\n\n", json!({"choices":[{"delta":v}]}));
        (
            frame(
                json!({"tool_calls":[{"index":0,"id":"c","function":{"name":"run","arguments":first}}]}),
            ) + &frame(json!({"content":"between"})),
            frame(json!({"tool_calls":[{"index":0,"function":{"arguments":"1}"}}]})),
            "data: [DONE]\n\n",
        )
    } else {
        let call = json!({"id":"fc","type":"function_call","call_id":"c","name":"run"});
        (
            event(json!({"type":"response.output_item.added","output_index":0,"item":call}))
                + &event(
                    json!({"type":"response.function_call_arguments.delta","item_id":"fc","delta":first}),
                )
                + &event(
                    json!({"type":"response.output_text.delta","output_index":1,"delta":"between"}),
                ),
            event(
                json!({"type":"response.function_call_arguments.delta","item_id":"fc","delta":"1}"}),
            ) + &event(json!({"type":"response.output_item.done","output_index":0,"item":call})),
            "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"output\":[]}}\n\n",
        )
    };
    let (reply, tx) = stream();
    tx.try_send(Ok(begin.into_bytes())).unwrap();
    let (_, mut r) = up
        .exchange(g.post(MSG, &body(MSG, model, true).to_string()), reply)
        .await;
    let mut buf = Vec::new();
    let wait = Duration::from_secs(4);
    for (marker, next) in [("partial_json", rest.as_str()), ("between", end)] {
        timeout(wait, async {
            while !String::from_utf8_lossy(&buf).contains(marker) {
                buf.extend(r.chunk().await.unwrap().expect("premature end"));
                assert!(buf.len() < 32768);
            }
        })
        .await
        .expect("a complete block waited for EOF");
        tx.send(Ok(next.as_bytes().to_vec())).await.unwrap();
    }
    buf.extend(timeout(wait, r.bytes()).await.unwrap().unwrap());
    let events = data(std::str::from_utf8(&buf).unwrap());
    let mut input = String::new();
    let mut block = 0;
    for v in &events {
        if !v["index"].is_null() {
            assert_eq!(v["index"], block);
        }
        if v["type"] == "content_block_stop" {
            block += 1;
        } else if v["type"] == "content_block_delta" && block == 0 {
            input += v["delta"]["partial_json"].as_str().unwrap();
        }
    }
    assert_eq!(input, format!("{first}1}}"));
    assert_eq!(block, 2);
    assert_eq!(events.last().unwrap()["type"], "message_stop");
    cases.record(format!(
        "Messages text between argument fragments via {model}"
    ));
}

pub(super) async fn local(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    for model in ["ch/m", "rs/m"] {
        mixed(g, up, cases, model).await;
    }
    for streaming in [true, false] {
        for path in [CHAT, RESPONSES] {
            interleaved(g, up, cases, path, streaming).await;
        }
        custom(g, up, cases, streaming).await;
    }
    for model in ["ch/m", "rs/m"] {
        orphan(g, up, cases, model).await;
    }
}
