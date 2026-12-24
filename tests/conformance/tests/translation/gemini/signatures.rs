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
}

pub(super) async fn storage(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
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
