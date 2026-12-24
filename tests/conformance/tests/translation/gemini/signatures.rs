use super::*;
use std::fs;

const RAW: &str = "function-call-7";
const SKIP: &str = "skip_thought_signature_validator";
async fn call(g: &Gateway, up: &mut Upstream, path: &str, stream: bool, sig: &str) -> String {
    let wire = json!({"responseId":"test-id","candidates":[{"content":{"parts":[{"functionCall":{"name":"now","id":RAW,"args":{"a":1}},"thoughtSignature":sig}]},"finishReason":"STOP"}]});
    let (_, r) = up
        .exchange(
            ask(g, path, "gen/m", stream),
            sse(format!("data: {wire}\n\n")),
        )
        .await;
    let text = r.text().await.unwrap();
    assert!(!text.contains(sig), "{path}");
    let rows = if stream {
        frames(&text)
    } else {
        vec![serde_json::from_str(&text).unwrap()]
    };
    let pointer = match (path, stream) {
        (MSG, false) => "/content/0/id",
        (MSG, true) => "/content_block/id",
        (CHAT, false) => "/choices/0/message/tool_calls/0/id",
        (CHAT, true) => "/choices/0/delta/tool_calls/0/id",
        (_, false) => "/output/0/call_id",
        (_, true) => "/item/call_id",
    };
    rows.iter()
        .find_map(|v| v.pointer(pointer)?.as_str())
        .unwrap_or_else(|| panic!("{path} {stream} {text}"))
        .into()
}
fn history(path: &str, id: &str) -> Value {
    let user = json!({"role":"user","content":"ping"});
    match path {
        MSG => {
            json!({"model":"gen/m","max_tokens":100,"messages":[user,{"role":"assistant","content":[{"type":"tool_use","id":id,"name":"now","input":{"a":1}}]},{"role":"user","content":[{"type":"tool_result","tool_use_id":id,"content":"ok"}]}]})
        }
        CHAT => {
            json!({"model":"gen/m","messages":[user,{"role":"assistant","tool_calls":[{"id":id,"type":"function","function":{"name":"now","arguments":"{\"a\":1}"}}]},{"role":"tool","tool_call_id":id,"content":"ok"}]})
        }
        GEN => {
            json!({"contents":[{"role":"user","parts":[{"text":"ping"}]},{"role":"model","parts":[{"functionCall":{"id":id,"name":"now","args":{"a":1}}}]},{"role":"user","parts":[{"functionResponse":{"id":id,"name":"now","response":{"output":"ok"}}}]}]})
        }
        _ => {
            json!({"model":"gen/m","input":[user,{"type":"function_call","call_id":id,"name":"now","arguments":"{\"a\":1}"},{"type":"function_call_output","call_id":id,"output":"ok"}]})
        }
    }
}
async fn answer(g: &Gateway, up: &mut Upstream, path: &str, id: &str, sig: &str) {
    let (sent, r) = up
        .exchange(
            g.post(path, &history(path, id).to_string()),
            sse(format!("{HEAD}{STOP}")),
        )
        .await;
    assert_eq!(r.status(), 200);
    assert!(r.text().await.unwrap().contains("先到🪶"));
    let v: Value = serde_json::from_slice(&sent.body).unwrap();
    let c = &v["contents"];
    let fc = &c[1]["parts"][0];
    let fr = &c[2]["parts"][0]["functionResponse"];
    let expected = if sig == SKIP { id } else { RAW };
    assert_eq!(fc["thoughtSignature"], sig, "{path}");
    assert_eq!(fc["functionCall"]["id"], expected);
    assert_eq!(fr["id"], expected);
    assert_eq!(fr["response"]["output"], "ok");
}

pub(super) async fn replay(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    let sig = "c2ln".repeat(1600);
    for path in [CHAT, MSG, RESPONSES] {
        for stream in [false, true] {
            let id = call(g, up, path, stream, &sig).await;
            assert!(
                id.starts_with("function-call-7__tsk16__") && id.len() == 40,
                "{path} {id}"
            );
            answer(g, up, path, &id, &sig).await;
            cases.record(format!("Gemini signed tool through {path} stream={stream}"));
        }
    }
    switches(g, up, cases, &sig).await;
}

fn check_exchange(body: &[u8], model: &str, expected: &str, label: &str) {
    let value: Value = serde_json::from_slice(body).unwrap();
    let (items, call, answer) = match model {
        "ch/m" => (&value["messages"], "/tool_calls/0/id", "/tool_call_id"),
        "rs/m" => (&value["input"], "/call_id", "/call_id"),
        _ => (
            &value["messages"],
            "/content/0/id",
            "/content/0/tool_use_id",
        ),
    };
    let ids: Vec<_> = items
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.pointer(call).or_else(|| v.pointer(answer))?.as_str())
        .collect();
    assert_eq!(ids, [expected, expected], "{label}: {value}");
    let raw = String::from_utf8_lossy(body);
    for key in ["thoughtSignature", "thought_signature", "c2ln"] {
        assert!(!raw.contains(key), "{label}: {value}");
    }
    if expected == RAW {
        assert!(!raw.contains("__ts"), "{label}: {value}");
    }
}

async fn switches(g: &Gateway, up: &mut Upstream, cases: &mut Cases, sig: &str) {
    let stored = call(g, up, CHAT, false, sig).await;
    assert!(stored.starts_with("function-call-7__tsk16__"));
    let inline = format!("{RAW}__ts344__{}", "A".repeat(344));
    for path in PATHS {
        for (model, dest, head, tail) in [
            ("ch/m", CHAT, C_HEAD, C_END),
            ("rs/m", RESPONSES, R_HEAD, R_END),
            ("msg/m", MSG, endings::M_HEAD, endings::M_END),
        ] {
            for (kind, id) in [("inline", inline.as_str()), ("file", stored.as_str())] {
                let label = format!("Gemini ID {kind} {path} -> {model}");
                let mut body = history(path, id);
                let url = if path == GEN {
                    format!("/v1beta/models/{model}:streamGenerateContent")
                } else {
                    body["model"] = model.into();
                    body["stream"] = true.into();
                    path.into()
                };
                let (sent, reply) = up
                    .exchange(
                        g.post(&url, &body.to_string()),
                        sse(format!("{head}{tail}")),
                    )
                    .await;
                assert_eq!(reply.status(), 200, "{label}");
                let _ = reply.bytes().await.unwrap();
                let native = path == dest && path != CHAT;
                check_exchange(&sent.body, model, if native { id } else { RAW }, &label);
                cases.record(label);
            }
        }
    }
}

async fn chat_bytes(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    let body = r#"{ "model" : "ch/m", "stream":true, "extension": {"id":"a__ts4__c2ln", "n":1.50},
        "messages":[{"role":"user", "content":"a__ts4__c2ln"},
        {"role":"assistant", "tool_calls":[{ "id": "ID", "type":"function", "function":{"name":"now","arguments":"{\"x\": 1.50}"}}]},
        {"role":"tool", "tool_call_id": "ID", "content":"ok"}] }"#;
    for (name, id, expected) in [
        ("strip", "a__ts4__c2ln", "a"),
        ("plain", "a", "a"),
        ("cut", "a__ts8__c2ln", "a__ts8__c2ln"),
        (
            "missing",
            "a__tsk16__AAAAAAAAAAAAAAAA",
            "a__tsk16__AAAAAAAAAAAAAAAA",
        ),
    ] {
        let template = if name == "plain" {
            body.replace("a__ts4__c2ln", "ordinary")
        } else {
            body.into()
        };
        let (sent, r) = up
            .exchange(
                g.post(CHAT, &template.replace("ID", id)),
                sse(format!("{C_HEAD}{C_END}")),
            )
            .await;
        assert_eq!(r.status(), 200);
        assert_eq!(
            sent.body.as_ref(),
            template
                .replace("ch/m", "m")
                .replace("ID", expected)
                .as_bytes(),
            "{name}"
        );
        cases.record(format!("Chat ID bytes {name}"));
    }
}

pub(super) async fn storage(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    chat_bytes(g, up, cases).await;
    let dir = g.signatures();
    let sig = "test opaque bytes!".repeat(400);
    let id = call(g, up, CHAT, false, &sig).await;
    let file = dir.join(id.strip_prefix("function-call-7__tsk16__").unwrap());
    assert_eq!(fs::read_to_string(&file).unwrap(), sig);
    answer(g, up, CHAT, &id[..30], SKIP).await;
    cases.record("Gemini shortened 30 byte ID is unsigned".into());
    fs::write(&file, "changed").unwrap();
    answer(g, up, MSG, &id, SKIP).await;
    cases.record("Gemini altered signature is unsigned".into());
    fs::remove_file(file).unwrap();
    answer(g, up, RESPONSES, &id, SKIP).await;
    cases.record("Gemini missing signature is unsigned".into());
    fs::remove_dir(&dir).unwrap();
    fs::write(&dir, "fixture blocks directory creation").unwrap();
    let id = call(g, up, CHAT, true, &sig).await;
    assert!(id.starts_with("function-call-7__tsr") && id.len() > sig.len());
    answer(g, up, CHAT, &id, &sig).await;
    cases.record("Gemini inline fallback beside CLI config".into());
}
