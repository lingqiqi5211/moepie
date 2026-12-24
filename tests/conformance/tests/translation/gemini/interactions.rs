//! Compare the client-visible part of the OpenCode recordings. Opaque
//! identities in the recordings are synthetic, as are the upstream replies.
use super::*;
const IX: &str = "/v1beta/interactions";
macro_rules! fixture {
    ($name:literal) => {
        include_str!(concat!("../../../fixtures/interactions/", $name))
    };
}
fn events(text: &str) -> Vec<Value> {
    text.replace("\r\n", "\n")
        .trim()
        .split("\n\n")
        .map(|frame| {
            let mut lines = frame.lines();
            let name = lines.next().unwrap().strip_prefix("event: ").unwrap();
            let data = lines.next().unwrap().strip_prefix("data: ").unwrap();
            assert!(lines.next().is_none());
            if name == "done" {
                assert_eq!(data, "[DONE]");
                return json!({"event_type":"done"});
            }
            let v: Value = serde_json::from_str(data).unwrap();
            assert_eq!(v["event_type"], name);
            v
        })
        .collect()
}
fn shape(text: &str) -> Vec<Value> {
    events(text)
        .into_iter()
        .map(|mut v| {
            if let Some(i) = v.get_mut("interaction") {
                let mut fields = json!({"model":i["model"],"object":i["object"]});
                if i["usage"].is_object() {
                    fields["status"] = i["status"].take();
                    for k in ["total_input_tokens", "total_output_tokens", "total_tokens"] {
                        fields[k] = i["usage"][k].take();
                    }
                }
                *i = fields;
            }
            v
        })
        .collect()
}
async fn recordings(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    let call = json!({"functionCall":{"id":"call_fixture","name":"get_weather","args":{"city":"Paris"}},"thoughtSignature":"fixture-sig-3"});
    for (name, req, expected, sig, parts, n, m) in [
        (
            "text",
            fixture!("text.req.json"),
            fixture!("text.sse"),
            "fixture-sig-1",
            vec![json!({"text":"hello"})],
            8,
            1,
        ),
        (
            "tool1",
            fixture!("tool1.req.json"),
            fixture!("tool1.sse"),
            "fixture-sig-2",
            vec![call],
            68,
            16,
        ),
        (
            "tool2",
            fixture!("tool2.req.json"),
            fixture!("tool2.sse"),
            "fixture-sig-4",
            vec![
                json!({"text":"The weather in Paris"}),
                json!({"text":" is sunny with a temperature of 22°C."}),
            ],
            92,
            16,
        ),
    ] {
        let mut wire = String::new();
        let count = parts.len();
        for (i, part) in std::iter::once(json!({"text":"","thoughtSignature":sig}))
            .chain(parts)
            .enumerate()
        {
            let mut item =
                json!({"candidates":[{"index":0,"content":{"role":"model","parts":[part]}}]});
            if i == count {
                item["candidates"][0]["finishReason"] = "STOP".into();
                item["usageMetadata"] =
                    json!({"promptTokenCount":n,"candidatesTokenCount":m,"totalTokenCount":n+m});
            }
            wire.push_str(&format!("data: {item}\r\n\r\n"));
        }
        let (sent, r) = up
            .exchange(
                g.post(IX, &req.replace("gemini-3.8-flash", "gen/m")),
                sse(wire),
            )
            .await;
        assert_eq!(r.status(), 200);
        assert!(
            r.headers()["content-type"]
                .to_str()
                .unwrap()
                .starts_with(SSE)
        );
        let raw = r.text().await.unwrap();
        assert_eq!(
            shape(&raw),
            shape(&expected.replace("gemini-3.8-flash", "gen/m")),
            "{name}"
        );
        assert_eq!(sent.uri, "/v1beta/models/m:streamGenerateContent?alt=sse");
        let v: Value = serde_json::from_slice(&sent.body).unwrap();
        let c = &v["contents"];
        assert_eq!(c[0]["role"], "user");
        assert_eq!(v["generationConfig"]["maxOutputTokens"], 2048);
        assert_eq!(
            v["generationConfig"]["thinkingConfig"]["thinkingLevel"],
            "low"
        );
        match name {
            "text" => assert_eq!(
                c[0]["parts"][0]["text"],
                "Reply with exactly one word: hello"
            ),
            "tool1" => {
                let decl = &v["tools"][0]["functionDeclarations"][0];
                assert_eq!(decl["name"], "get_weather");
                assert_eq!(decl["description"], "Get current weather for a city.");
                assert_eq!(
                    v["toolConfig"]["functionCallingConfig"],
                    json!({"mode":"ANY","allowedFunctionNames":["get_weather"]})
                );
                assert_eq!(
                    v["systemInstruction"]["parts"][0]["text"],
                    "Use get_weather for weather questions. Answer concisely after receiving the result."
                );
            }
            _ => {
                assert_eq!(c.as_array().unwrap().len(), 3);
                assert_eq!(c[1]["role"], "model");
                assert_eq!(c[2]["role"], "user");
                let p = &c[1]["parts"];
                assert_eq!(p[0]["thoughtSignature"], "fixture-sig-2");
                assert_eq!(p[1]["thoughtSignature"], "fixture-sig-3");
                assert_eq!(p[1]["functionCall"]["name"], "get_weather");
                assert_eq!(p[1]["functionCall"]["args"], json!({"city":"Paris"}));
                let fr = &c[2]["parts"][0]["functionResponse"];
                assert_eq!(fr["name"], "get_weather");
                assert_eq!(
                    fr["response"],
                    json!({"temperature":22,"condition":"sunny"})
                );
                assert_eq!(v["toolConfig"]["functionCallingConfig"]["mode"], "NONE");
            }
        }
        cases.record(format!("Interactions OpenCode {name}"));
    }
}
async fn through_chat(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    for stream in [true, false] {
        let mut input = json!({"model":"ch/m","input":"hello","stream":stream});
        let reason = if stream { "length" } else { "stop" };
        let mut wire = String::new();
        for (text, end) in [("hel", None), ("lo", Some(reason))] {
            let mut d =
                json!({"choices":[{"index":0,"delta":{"content":text},"finish_reason":end}]});
            if end.is_some() {
                d["usage"] = json!({"prompt_tokens":8,"completion_tokens":2});
            }
            wire.push_str(&format!("data: {d}\n\n"));
        }
        wire.push_str("data: [DONE]\n\n");
        let (sent, r) = up.exchange(g.post(IX, &input.to_string()), sse(wire)).await;
        assert_eq!(r.status(), 200);
        assert_eq!(sent.uri, CHAT);
        let v: Value = serde_json::from_slice(&sent.body).unwrap();
        assert_eq!(v["messages"][0]["content"], input["input"].take());
        let item = if stream {
            let rows = events(&r.text().await.unwrap());
            assert_eq!(
                rows.iter()
                    .map(|x| x["event_type"].as_str().unwrap())
                    .collect::<Vec<_>>(),
                [
                    "interaction.created",
                    "interaction.status_update",
                    "step.start",
                    "step.delta",
                    "step.delta",
                    "step.stop",
                    "interaction.completed",
                    "done"
                ]
            );
            assert_eq!(rows[3]["delta"]["text"], "hel");
            assert_eq!(rows[4]["delta"]["text"], "lo");
            assert_eq!(rows[6]["interaction"]["status"], "incomplete");
            rows[6]["interaction"].clone()
        } else {
            assert!(
                r.headers()["content-type"]
                    .to_str()
                    .unwrap()
                    .starts_with("application/json")
            );
            let v: Value = serde_json::from_slice(&r.bytes().await.unwrap()).unwrap();
            assert_eq!(
                v["steps"],
                json!([{"type":"model_output","content":[{"type":"text","text":"hello"}]}])
            );
            assert_eq!(v["status"], "completed");
            v
        };
        assert_eq!(item["model"], "ch/m");
        assert_eq!(item["object"], "interaction");
        assert_eq!(item["usage"]["total_input_tokens"], 8);
        assert_eq!(item["usage"]["total_output_tokens"], 2);
        cases.record(format!("Interactions through Chat stream={stream}"));
    }
}
async fn failures(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    for (key, body, msg) in [
        (
            "previous_interaction_id",
            fixture!("previous.req.json"),
            "previous_interaction_id is not supported: magpie keeps no interactions. Send the whole conversation in input, with store false",
        ),
        (
            "continuation_token",
            r#"{"model":"gen/m","input":"hi","continuation_token":"c"}"#,
            "continuation_token is not supported: magpie keeps no interactions. Send the whole conversation in input, with store false",
        ),
        (
            "agent",
            r#"{"agent":"research","input":"hi"}"#,
            "agent is not supported: magpie serves models, not Google's agents",
        ),
        (
            "background",
            r#"{"model":"gen/m","input":"hi","background":true}"#,
            "background is not supported: magpie answers while the request is open",
        ),
    ] {
        let v = object(g.post(IX, body), 400, key).await;
        assert_eq!(
            v["error"],
            json!({"status":"INVALID_ARGUMENT","code":400,"message":msg})
        );
        up.assert_idle();
        cases.record(format!("Interactions rejects {key}"));
    }
    let bad=Response::builder().status(400).header("content-type","application/json").body(Body::from(r#"{"error":{"message":"bad request: the prompt is malformed","type":"invalid_request_error"}}"#)).unwrap();
    let (_, r) = up
        .exchange(
            g.post(IX, r#"{"model":"ch/m","input":"bad","stream":true}"#),
            bad,
        )
        .await;
    assert_eq!(r.status(), 400);
    let v: Value = serde_json::from_slice(&r.bytes().await.unwrap()).unwrap();
    assert_eq!(v["error"]["code"], 400);
    assert_eq!(v["error"]["status"], "INVALID_ARGUMENT");
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap()
            .contains("malformed")
    );
    cases.record("Interactions before headers".into());
    let fail =
        json!({"error":{"code":503,"message":"The model is overloaded.","status":"UNAVAILABLE"}});
    let (_, r) = up
        .exchange(
            g.post(IX, r#"{"model":"gen/m","input":"hi","stream":true}"#),
            sse(format!("{HEAD}data: {fail}\n\n")),
        )
        .await;
    assert_eq!(r.status(), 200);
    let rows = events(&r.text().await.unwrap());
    let e = rows.last().unwrap();
    assert_eq!(e["event_type"], "error");
    assert_eq!(e["error"]["code"], "UNAVAILABLE");
    assert!(
        e["error"]["message"]
            .as_str()
            .unwrap()
            .contains("overloaded")
    );
    assert!(
        !rows
            .iter()
            .any(|e| e["event_type"] == "interaction.completed")
    );
    cases.record("Interactions error after text".into());
}
pub(super) async fn shared(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    recordings(g, up, cases).await;
    through_chat(g, up, cases).await;
    let req = r#"{"model":"gen/m","stream":true,"input":[{"type":"user_input","content":"weather?"},{"type":"function_call","id":"a","name":"get_weather","arguments":{}},{"type":"function_result","call_id":"a","result":"sunny"},{"type":"function_call","id":"b","name":"get_time","arguments":{}},{"type":"function_result","call_id":"x","result":"noon"}]}"#;
    let (sent, r) = up
        .exchange(g.post(IX, req), sse(format!("{HEAD}{STOP}")))
        .await;
    assert_eq!(r.status(), 200);
    assert!(r.text().await.unwrap().contains("interaction.completed"));
    let v: Value = serde_json::from_slice(&sent.body).unwrap();
    let c = &v["contents"];
    assert_eq!(c[2]["parts"][0]["functionResponse"]["name"], "get_weather");
    assert!(
        !c[4]["parts"][0]["functionResponse"]["name"]
            .as_str()
            .unwrap()
            .is_empty()
    );
    cases.record("Interactions named and orphan function results".into());
    failures(g, up, cases).await;
}
pub(super) async fn typed_fields(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    for (name, extra, detail) in [
        (
            "previous ID",
            json!({"previous_interaction_id":42}),
            "json: cannot unmarshal number into Go struct field ixRequest.previous_interaction_id of type string",
        ),
        (
            "fractional limit",
            json!({"generation_config":{"max_output_tokens":1.5}}),
            "json: cannot unmarshal number 1.5 into Go struct field ixGenConfig.generation_config.max_output_tokens of type int",
        ),
        (
            "image size",
            json!({"generation_config":{"image_config":{"image_size":false}}}),
            "json: cannot unmarshal bool into Go struct field .generation_config.image_config.image_size of type string",
        ),
        (
            "format",
            json!({"response_format":[{"mime_type":7}]}),
            "response_format: json: cannot unmarshal number into Go struct field .mime_type of type string",
        ),
        (
            "safety",
            json!({"safety_settings":{}}),
            r#"safety_settings: json: cannot unmarshal object into Go value of type []struct { Type string "json:\"type\""; Category string "json:\"category\""; Threshold string "json:\"threshold\"" }"#,
        ),
        (
            "safety category",
            json!({"safety_settings":[{"category":false}]}),
            "safety_settings: json: cannot unmarshal bool into Go struct field .category of type string",
        ),
        (
            "literal",
            json!({"input":{"type":"function_call","name":"run","arguments":"not-json"}}),
            "input[0]: arguments: invalid character 'o' in literal null (expecting 'u')",
        ),
        (
            "object key",
            json!({"input":{"type":"function_call","name":"run","arguments":"{bad}"}}),
            "input[0]: arguments: invalid character 'b' looking for beginning of object key string",
        ),
    ] {
        let mut body = json!({"model":"gen/m","input":"hi","stream":true});
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let v = object(g.post(IX, &body.to_string()), 400, name).await;
        assert_eq!(
            v["error"],
            json!({"status":"INVALID_ARGUMENT","code":400,"message":format!("invalid request: {detail}")}),
            "{name}"
        );
        up.assert_idle();
        cases.record(format!("Interactions invalid {name}"));
    }
}

pub(super) async fn live(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    let wait = Duration::from_secs(4);
    for mode in ["cancel", "reset", "eof"] {
        let (wire, tx) = stream();
        tx.try_send(Ok(HEAD.as_bytes().to_vec())).unwrap();
        let (_, mut r) = up
            .exchange(
                g.post(IX, r#"{"model":"gen/m","stream":true,"input":"hi"}"#),
                wire,
            )
            .await;
        let mut out = Vec::new();
        timeout(wait, async {
            while !String::from_utf8_lossy(&out).contains("先到🪶") {
                out.extend(r.chunk().await.unwrap().expect("first delta"));
                assert!(out.len() < 65536);
            }
        })
        .await
        .expect("waited for EOF");
        if mode == "cancel" {
            drop(r);
            timeout(wait, tx.closed())
                .await
                .expect("provider survived cancel");
        } else {
            if mode == "reset" {
                tx.send(Err(io::Error::other("fixture reset")))
                    .await
                    .unwrap();
            }
            drop(tx);
            out.extend(timeout(wait, r.bytes()).await.unwrap().unwrap());
            let rows = events(&String::from_utf8(out).unwrap());
            assert_eq!(rows.last().unwrap()["event_type"], "error");
            assert!(
                !rows
                    .iter()
                    .any(|e| e["event_type"] == "interaction.completed")
            );
        }
        cases.record(format!("Interactions first delta before {mode}"));
    }
    let failure = json!({"error":{"code":503,"status":"UNAVAILABLE","message":"busy"}});
    for tail in [String::new(), format!("data: {failure}\n\n")] {
        let (_, r) = up
            .exchange(
                g.post(IX, r#"{"model":"gen/m","input":"hi"}"#),
                sse(format!("{HEAD}{tail}")),
            )
            .await;
        assert_eq!(r.status(), 502);
        let v: Value = r.json().await.unwrap();
        assert_eq!(v["error"]["status"], "UNAVAILABLE");
        assert!(v.get("steps").is_none());
        let kind = if tail.is_empty() { "eof" } else { "error" };
        cases.record(format!(
            "Interactions buffered {kind} discards partial steps"
        ));
    }
}
