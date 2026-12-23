//! Structured payloads across the same four protocols as the text matrix.
use super::{CHAT, Cases, Gateway, Upstream, Value, json, protocols::Protocol::*, reply};

pub(super) async fn shared(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    images(g, up, cases, true).await;
    parallel(g, up, cases, true).await;
}

pub(super) async fn exercise(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    images(g, up, cases, false).await;
    signed_history(g, up, cases).await;
    parallel(g, up, cases, false).await;
    text_call(g, up, cases).await;
    up.assert_idle();
}

async fn images(g: &Gateway, up: &mut Upstream, cases: &mut Cases, shared: bool) {
    const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+sRz8AAAAASUVORK5CYII=";
    let uri = format!("data:image/png;base64,{PNG}");
    for dest in [Chat, Anthropic, Responses, Gemini] {
        if shared != matches!(dest, Chat | Responses) {
            continue;
        }
        let mut input = Chat.input(dest.model(), false);
        input["messages"][0]["content"] = json!([
            {"type":"text","text":"look"}, {"type":"image_url","image_url":{"url":uri}}
        ]);
        let (call, r) = up
            .exchange(g.post(CHAT, &input.to_string()), dest.mock(dest != Chat))
            .await;
        assert_eq!(r.status(), 200);
        assert_eq!(
            r.json::<Value>().await.unwrap()["choices"][0]["message"]["content"],
            "hello!"
        );
        let sent: Value = serde_json::from_slice(&call.body).unwrap();
        match dest {
            Chat => assert_eq!(sent["messages"], input["messages"]),
            Anthropic => assert_eq!(
                sent["messages"][0]["content"][1]["source"],
                json!({"type":"base64","media_type":"image/png","data":PNG})
            ),
            Responses => assert_eq!(
                sent["input"][0]["content"][1],
                json!({"type":"input_image","image_url":uri,"detail":"auto"})
            ),
            Gemini => assert_eq!(
                sent["contents"][0]["parts"][1]["inlineData"],
                json!({"mimeType":"image/png","data":PNG})
            ),
        }
        cases.record(format!("Chat inline PNG -> {dest:?}"));
    }
}

async fn signed_history(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    let blocks = json!([
        {"type":"thinking","thinking":"retain exactly\n  line 2","signature":"opaque+/sig=="},
        {"type":"redacted_thinking","data":"opaque+/data=="},
        {"type":"text","text":"history"}
    ]);
    let mut input = Anthropic.input(Anthropic.model(), false);
    input["thinking"] = json!({"type":"enabled","budget_tokens":1024});
    input["max_tokens"] = json!(2048);
    let answer = json!({"type":"message","id":"msg_1","role":"assistant","model":"m1","content":blocks,"stop_reason":"end_turn","usage":{"input_tokens":3,"output_tokens":9}});
    let ask = |body: &Value| g.post("/v1/messages", &body.to_string());
    let (_, r) = up
        .exchange(
            ask(&input),
            reply(200, "application/json", answer.to_string()),
        )
        .await;
    let content = r.json::<Value>().await.unwrap()["content"].take();
    assert_eq!(content, blocks);
    input["messages"].as_array_mut().unwrap().extend([
        json!({"role":"assistant","content":content}),
        json!({"role":"user","content":"continue"}),
    ]);
    let (call, r) = up.exchange(ask(&input), Anthropic.mock(false)).await;
    assert_eq!(r.status(), 200);
    let sent: Value = serde_json::from_slice(&call.body).unwrap();
    assert_eq!(sent["messages"][1]["content"], blocks);
    cases.record("Messages signed and redacted thinking round trip".into());

    let mut cached = Anthropic.input(Anthropic.model(), false);
    cached["system"] =
        json!([{"type":"text","text":"system","cache_control":{"type":"ephemeral"}}]);
    cached["messages"][0]["content"] =
        json!([{"type":"text","text":"repeat","cache_control":{"type":"ephemeral","ttl":"1h"}}]);
    let (call, r) = up.exchange(ask(&cached), Anthropic.mock(false)).await;
    assert_eq!(r.status(), 200);
    let sent: Value = serde_json::from_slice(&call.body).unwrap();
    assert_eq!(sent["system"], cached["system"]);
    assert_eq!(sent["messages"], cached["messages"]);
    cases.record("Messages system and one-hour cache boundaries".into());
}

fn chat_stream(deltas: &[Value], finish: &str) -> String {
    let mut data = String::new();
    for delta in deltas {
        let chunk = json!({"id":"c","model":"m1","choices":[{"index":0,"delta":delta}]});
        data.push_str(&format!("data: {chunk}\n\n"));
    }
    let end =
        json!({"id":"c","model":"m1","choices":[{"index":0,"delta":{},"finish_reason":finish}]});
    format!("{data}data: {end}\n\ndata: [DONE]\n\n")
}

pub(super) fn events(text: &str) -> Vec<Value> {
    text.lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .filter(|s| *s != "[DONE]")
        .map(|s| serde_json::from_str(s).unwrap())
        .collect()
}

async fn parallel(g: &Gateway, up: &mut Upstream, cases: &mut Cases, shared: bool) {
    // Two calls start together. A translator must associate each fragment with
    // its index, even when the client requires blocks to finish in order.
    let chunks = chat_stream(
        &[
            json!({"tool_calls":[
                {"index":0,"id":"call_left","type":"function","function":{"name":"left","arguments":"{\"x\":"}},
                {"index":1,"id":"call_right","type":"function","function":{"name":"right","arguments":"{\"y\":"}}
            ]}),
            json!({"tool_calls":[{"index":0,"function":{"arguments":"1}"}},{"index":1,"function":{"arguments":"2}"}}]}),
        ],
        "tool_calls",
    );
    let expected = [
        ("call_left", "left", json!({"x":1})),
        ("call_right", "right", json!({"y":2})),
    ];
    for client in [Anthropic, Responses, Gemini] {
        if shared != (client == Responses) {
            continue;
        }
        for stream in [false, true] {
            let mut body = client.input(Chat.model(), stream);
            let tools =
                ["left", "right"].map(|name| json!({"name":name,"parameters":{"type":"object"}}));
            body["tools"] = match client {
                Anthropic => {
                    json!(tools.map(|t| json!({"name":t["name"],"input_schema":t["parameters"]})))
                }
                Responses => json!(tools.map(|mut t| {
                    t["type"] = json!("function");
                    t
                })),
                Gemini => json!([{"functionDeclarations":tools}]),
                Chat => unreachable!(),
            };
            let request = g.post(&client.path(Chat.model(), stream), &body.to_string());
            let (call, r) = up
                .exchange(request, reply(200, "text/event-stream", chunks.clone()))
                .await;
            let sent: Value = serde_json::from_slice(&call.body).unwrap();
            assert_eq!(sent["tools"][0]["function"]["name"], "left");
            assert_eq!(sent["tools"][1]["function"]["name"], "right");
            assert_eq!(r.status(), 200);
            let raw = r.text().await.unwrap();
            let parts = if stream {
                events(&raw)
            } else {
                vec![serde_json::from_str(&raw).unwrap()]
            };
            let last = parts.last().unwrap();
            let rows = match client {
                Anthropic if stream => {
                    assert_eq!(last["type"], "message_stop");
                    let mut rows = Vec::new();
                    for (i, _) in expected.iter().enumerate() {
                        let block = parts
                            .iter()
                            .find(|v| v["type"] == "content_block_start" && v["index"] == i)
                            .unwrap();
                        let mut row = block["content_block"].clone();
                        let args: String = parts
                            .iter()
                            .filter(|v| v["index"] == i)
                            .filter_map(|v| v["delta"]["partial_json"].as_str())
                            .collect();
                        row["input"] = serde_json::from_str(&args).unwrap();
                        rows.push(row);
                    }
                    rows
                }
                Anthropic => {
                    assert_eq!(last["stop_reason"], "tool_use");
                    last["content"].as_array().unwrap().clone()
                }
                Responses => {
                    let output = if stream {
                        assert_eq!(last["type"], "response.completed");
                        &last["response"]
                    } else {
                        last
                    };
                    output["output"].as_array().unwrap().clone()
                }
                Gemini => parts
                    .iter()
                    .flat_map(|v| v["candidates"][0]["content"]["parts"].as_array().unwrap())
                    .map(|part| part["functionCall"].clone())
                    .collect(),
                Chat => unreachable!(),
            };
            assert_eq!(rows.len(), 2);
            for (i, (id, name, args)) in expected.iter().enumerate() {
                let row = &rows[i];
                assert_eq!(row["name"], *name);
                assert_eq!(row[if client == Responses { "call_id" } else { "id" }], *id);
                let got = match client {
                    Responses => serde_json::from_str(row["arguments"].as_str().unwrap()).unwrap(),
                    Anthropic => row["input"].clone(),
                    Gemini => row["args"].clone(),
                    Chat => unreachable!(),
                };
                assert_eq!(&got, args);
            }
            cases.record(format!(
                "interleaved Chat calls -> {client:?}, stream={stream}"
            ));
        }
    }
}

async fn text_call(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    let mut input = Chat.input(Chat.model(), true);
    input["tools"] = json!([{"type":"function","function":{"name":"lookup","parameters":{"type":"object","properties":{"item":{"type":"string"}}}}}]);
    let text = chat_stream(
        &[
            json!({"content":"Checking.\n\n<tool"}),
            json!({"content":r#"_call>{"name":"lookup","arguments":{"item":"books"}}"#}),
            json!({"content":"</tool_call>"}),
        ],
        "stop",
    );
    let (_, r) = up
        .exchange(
            g.post(CHAT, &input.to_string()),
            reply(200, "text/event-stream", text),
        )
        .await;
    let raw = r.text().await.unwrap();
    assert!(!raw.contains("tool_call>"));
    let chunks = events(&raw);
    let functions: Vec<_> = chunks
        .iter()
        .filter_map(|v| v.pointer("/choices/0/delta/tool_calls/0/function"))
        .collect();
    assert_eq!(functions[0]["name"], "lookup");
    let args: String = functions
        .iter()
        .filter_map(|v| v["arguments"].as_str())
        .collect();
    assert_eq!(
        serde_json::from_str::<Value>(&args).unwrap(),
        json!({"item":"books"})
    );
    assert!(
        chunks
            .iter()
            .any(|v| v["choices"][0]["finish_reason"] == "tool_calls")
    );
    cases.record("text call split across SSE chunks becomes a tool call".into());
}
