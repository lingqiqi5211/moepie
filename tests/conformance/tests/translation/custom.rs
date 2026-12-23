//! A Chat client may mix nested custom tools with legacy flat ones.
use super::{CHAT, Cases, Gateway, RESPONSES, Upstream, stream};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::time::timeout;

// Stop inside the JSON escape for the newline. The client must already
// have the prefix before we let the provider send any more arguments.
const HEAD: &str = r#"data: {"type":"response.output_item.added","output_index":0,"item":{"type":"function_call","id":"fc_a","call_id":"a","name":"now","arguments":""}}

data: {"type":"response.function_call_arguments.delta","output_index":0,"delta":"{\"input\":\"raw\\"}

"#;
const TAIL: &str = r#"data: {"type":"response.output_item.added","output_index":1,"item":{"type":"function_call","id":"fc_b","call_id":"b","name":"flat","arguments":""}}

data: {"type":"response.function_call_arguments.delta","output_index":1,"delta":"{\"input\":\"other\"}"}

data: {"type":"response.function_call_arguments.delta","output_index":0,"delta":"ntext\\uD83E"}

data: {"type":"response.function_call_arguments.delta","output_index":0,"delta":"\\uDEB6\"}"}

data: {"type":"response.completed","response":{"status":"completed","output":[]}}

"#;

pub(super) async fn exercise(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    for streaming in [false, true] {
        let body = json!({"model":"resp/m","messages":[{"role":"user","content":"ping"}],"stream":streaming,
            "tools":[{"type":"custom","custom":{"name":"now"}},{"type":"custom","name":"flat"}]});
        let (answer, tx) = stream();
        tx.try_send(Ok(HEAD.as_bytes())).unwrap();
        if !streaming {
            tx.try_send(Ok(TAIL.as_bytes())).unwrap();
        }
        let (sent, mut r) = up.exchange(g.post(CHAT, &body.to_string()), answer).await;
        assert_eq!(sent.uri, RESPONSES);
        let sent: Value = serde_json::from_slice(&sent.body).unwrap();
        for (i, name) in ["now", "flat"].iter().enumerate() {
            assert_eq!(sent["tools"][i]["name"], *name);
            assert_eq!(sent["tools"][i]["type"], "function");
        }
        assert_eq!(r.status(), 200);
        if streaming {
            let mut received = Vec::new();
            timeout(Duration::from_secs(4), async {
                while !received.ends_with(b"\n\n")
                    || !String::from_utf8_lossy(&received).contains("raw")
                {
                    received.extend(r.chunk().await.unwrap().expect("missing input delta"));
                    assert!(received.len() < 32768);
                }
            })
            .await
            .expect("custom input waited for the completed call");
            assert!(String::from_utf8_lossy(&received).contains(r#""input":"raw""#));
            tx.send(Ok(TAIL.as_bytes())).await.unwrap();
            received.extend(r.bytes().await.unwrap());
            check_stream(&String::from_utf8(received).unwrap());
        } else {
            let reply = r.json::<Value>().await.unwrap();
            let choice = &reply["choices"][0];
            assert_eq!(choice["finish_reason"], "tool_calls");
            assert_eq!(
                choice["message"]["tool_calls"],
                json!([
                    {"id":"a","type":"custom","custom":{"name":"now","input":"raw\ntext🪶"}},
                    {"id":"b","type":"function","function":{"name":"flat","arguments":r#"{"input":"other"}"#}}
                ])
            );
        }
        cases.record(format!(
            "nested and flat Chat custom replies stream={streaming}"
        ));
    }
}

fn check_stream(text: &str) {
    assert!(text.trim_end().ends_with("data: [DONE]"));
    let mut calls = [Vec::new(), Vec::new()];
    let mut finished = false;
    for data in text.lines().filter_map(|line| line.strip_prefix("data: ")) {
        if data == "[DONE]" {
            break;
        }
        let chunk: Value = serde_json::from_str(data).unwrap();
        let choice = &chunk["choices"][0];
        finished |= choice["finish_reason"] == "tool_calls";
        if let Some(items) = choice["delta"]["tool_calls"].as_array() {
            for item in items {
                calls[item["index"].as_u64().unwrap() as usize].push(item.clone());
            }
        }
    }
    assert!(finished);
    assert_eq!(
        calls[0][0],
        json!({"index":0,"id":"a","type":"custom","custom":{"name":"now","input":""}})
    );
    assert_eq!(
        calls[1][0],
        json!({"index":1,"id":"b","type":"function","function":{"name":"flat","arguments":""}})
    );
    let input: String = calls[0]
        .iter()
        .map(|v| {
            assert!(v.get("function").is_none());
            v["custom"]["input"].as_str().unwrap()
        })
        .collect();
    assert_eq!(input, "raw\ntext🪶");
    let arguments: String = calls[1]
        .iter()
        .map(|v| {
            assert!(v.get("custom").is_none());
            v["function"]["arguments"].as_str().unwrap()
        })
        .collect();
    assert_eq!(arguments, r#"{"input":"other"}"#);
}
