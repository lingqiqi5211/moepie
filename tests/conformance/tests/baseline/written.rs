//! Exercise each protocol on both sides of a real CLI. Substitute the same
//! message in every delta and terminal snapshot of the pinned recordings.
use super::{
    Cases, Gateway, Upstream, Value,
    content::events,
    json,
    protocols::Protocol::{self, *},
    reply,
};
use axum::body::to_bytes;

const WIRES: [Protocol; 4] = [Chat, Responses, Anthropic, Gemini];

fn input(client: Protocol, dest: Protocol, stream: bool) -> String {
    let mut v = client.input(dest.model(), stream);
    let f = json!({"name":"lookup","parameters":{"type":"object","properties":{"item":{"type":"string"}}}});
    v["tools"] = match client {
        Chat => json!([{"type":"function","function":f}]),
        Responses => json!([{"type":"function","name":"lookup","parameters":f["parameters"]}]),
        Anthropic => json!([{"name":"lookup","input_schema":f["parameters"]}]),
        Gemini => json!([{"functionDeclarations":[f]}]),
    };
    v.to_string()
}

struct Route {
    client: Protocol,
    dest: Protocol,
    stream: bool,
}

async fn exchange(g: &Gateway, up: &mut Upstream, route: Route, body: &str, text: &str) -> String {
    let Route {
        client,
        dest,
        stream,
    } = route;
    let sse = stream || client != dest || dest == Gemini;
    let data = to_bytes(dest.mock(sse).into_body(), 16384).await.unwrap();
    let bytes = std::str::from_utf8(&data)
        .unwrap()
        .replace("\"hello!\"", &json!(text).to_string());
    let source = reply(
        200,
        if sse {
            "text/event-stream"
        } else {
            "application/json"
        },
        bytes,
    );
    let (_, r) = up
        .exchange(g.post(&client.path(dest.model(), stream), body), source)
        .await;
    let status = r.status();
    let raw = r.text().await.unwrap();
    assert_eq!(status, 200, "{client:?} via {dest:?} {stream} {raw}");
    raw
}

fn responses_call<'a>(frames: &'a [Value], stream: bool, raw: &str) -> (&'a Value, Value) {
    let last = frames.last().unwrap();
    let v = if stream { &last["response"] } else { last };
    let calls: Vec<_> = v["output"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|p| p["type"] == "function_call")
        .collect();
    assert_eq!(calls.len(), 1, "{raw}");
    let call = calls[0];
    if stream {
        let done = frames
            .iter()
            .find(|e| {
                e["type"] == "response.output_item.done" && e["item"]["type"] == "function_call"
            })
            .unwrap();
        assert_eq!(done["item"]["call_id"], call["call_id"]);
        assert_eq!(done["item"]["arguments"], call["arguments"]);
    }
    (
        &call["name"],
        serde_json::from_str(call["arguments"].as_str().unwrap()).unwrap(),
    )
}

fn check(client: Protocol, stream: bool, raw: &str) {
    let frames: Vec<Value> = if stream {
        events(raw)
    } else {
        vec![serde_json::from_str(raw).unwrap()]
    };
    let last = frames.last().unwrap();
    let (name, args) = match client {
        Chat => {
            let part = if stream { "delta" } else { "message" };
            let functions: Vec<_> = frames
                .iter()
                .map(|v| &v["choices"][0][part]["tool_calls"][0]["function"])
                .filter(|v| !v.is_null())
                .collect();
            assert!(
                frames
                    .iter()
                    .any(|v| v["choices"][0]["finish_reason"] == "tool_calls"),
                "{raw}"
            );
            let args: String = functions
                .iter()
                .filter_map(|f| f["arguments"].as_str())
                .collect();
            (&functions[0]["name"], serde_json::from_str(&args).unwrap())
        }
        Responses => responses_call(&frames, stream, raw),
        Anthropic if stream => {
            let block = frames
                .iter()
                .find(|v| v["content_block"]["type"] == "tool_use")
                .unwrap();
            let args: String = frames
                .iter()
                .filter(|v| v["index"] == block["index"])
                .filter_map(|v| v["delta"]["partial_json"].as_str())
                .collect();
            assert!(
                frames
                    .iter()
                    .any(|v| v["delta"]["stop_reason"] == "tool_use")
            );
            (
                &block["content_block"]["name"],
                serde_json::from_str(&args).unwrap(),
            )
        }
        Anthropic => {
            assert_eq!(last["stop_reason"], "tool_use");
            let tool = last["content"].as_array().unwrap().last().unwrap();
            (&tool["name"], tool["input"].clone())
        }
        Gemini => {
            let calls: Vec<_> = frames
                .iter()
                .flat_map(|v| {
                    v["candidates"][0]["content"]["parts"]
                        .as_array()
                        .into_iter()
                        .flatten()
                })
                .filter_map(|p| p.get("functionCall"))
                .collect();
            assert_eq!(calls.len(), 1, "{raw}");
            (&calls[0]["name"], calls[0]["args"].clone())
        }
    };
    assert_eq!(name, "lookup", "{raw}");
    assert_eq!(args, json!({"item":"books"}), "{raw}");
    assert!(
        raw.contains("Checking.")
            && !raw.contains("<invoke")
            && !raw.contains("DSML")
            && !raw.contains("tool_call>")
            && !raw.contains("arg_key"),
        "{raw}"
    );
}

pub(super) async fn shared(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    for dest in WIRES {
        for client in WIRES {
            let text = match client {
                Chat => {
                    r#"Checking.<tool_call>{"name":"lookup","arguments":{"item":"books"}}</tool_call>"#
                }
                Responses => {
                    r#"Checking.<invoke name="lookup"><parameter name="item">books</parameter></invoke>"#
                }
                Anthropic => {
                    r#"Checking.<｜DSML｜function_calls><｜DSML｜invoke name="lookup"><｜DSML｜parameter name="item" string="true">books</｜DSML｜parameter></｜DSML｜invoke></｜DSML｜function_calls>"#
                }
                Gemini => {
                    r#"Checking.<tool_call>lookup<arg_key>item</arg_key><arg_value>books</arg_value></tool_call>"#
                }
            };
            for stream in [false, true] {
                let raw = exchange(
                    g,
                    up,
                    Route {
                        client,
                        dest,
                        stream,
                    },
                    &input(client, dest, stream),
                    text,
                )
                .await;
                check(client, stream, &raw);
                cases.record(format!(
                    "written call {client:?} via {dest:?} stream={stream}"
                ));
            }
        }
    }
    for stream in [false, true] {
        let body = json!({"model":Chat.model(),"input":"run","stream":stream,"tools":[{"type":"custom","name":"exec","description":"Run JS"}]});
        let text = "Thinking.<tool_call>exec<arg_key>input</arg_key><arg_value>print(1)\nprint(2)</arg_value></tool_call>";
        let raw = exchange(
            g,
            up,
            Route {
                client: Responses,
                dest: Chat,
                stream,
            },
            &body.to_string(),
            text,
        )
        .await;
        let response: Value = if stream {
            events(&raw).last().unwrap()["response"].clone()
        } else {
            serde_json::from_str(&raw).unwrap()
        };
        let call = response["output"].as_array().unwrap().last().unwrap();
        assert_eq!(call["type"], "custom_tool_call", "{raw}");
        assert_eq!(call["input"], "print(1)\nprint(2)");
        assert_eq!(call["name"], "exec");
        cases.record(format!("written GLM custom call stream={stream}"));
    }
    // A relay can escape the brackets and label its JSON as plain text.
    let text = r#"Checking.<tool_call>{"name":"lookup","arguments":{"item":"books"}}</tool_call>"#;
    let msg = json!({"role":"assistant","content":text});
    let response = json!({"id":"c1","object":"chat.completion","model":"m1","choices":[{"index":0,"message":msg,"finish_reason":"stop"}],"usage":{"total_tokens":5}});
    let data = response
        .to_string()
        .replace('<', r"\u003c")
        .replace('>', r"\u003e");
    let (_, r) = up
        .exchange(
            g.post(super::CHAT, &input(Chat, Chat, false)),
            reply(200, "text/plain; charset=utf-8", data),
        )
        .await;
    assert_eq!(r.status(), 200);
    let body = r.text().await.unwrap();
    check(Chat, false, &body);
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["usage"]["total_tokens"], 5);
    assert_eq!(v["id"], "c1");
    cases.record("escaped Chat call under text/plain".into());
}
