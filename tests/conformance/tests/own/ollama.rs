use super::*;
use std::time::Duration;
use tokio::time::timeout;

const ANSWER: &str = r#"{"id":"c1","model":"m1","choices":[{"index":0,"message":{"role":"assistant","content":"hello"},"finish_reason":"stop"}],"usage":{"prompt_tokens":8,"completion_tokens":3,"total_tokens":11}}"#;
const CHAT_BODY: &str =
    r#"{"model":"fake/m1:latest","messages":[{"role":"user","content":"hi"}],"stream":false}"#;
const PROMPT: &str = r#"{"model":"fake/m1","prompt":"hi"}"#;

#[tokio::test]
async fn ollama_live() {
    let mut up = Upstream::start().await;
    let g = Target::selected().start(&up.url).await;
    for (path, body, field) in [
        ("/api/chat", CHAT_BODY, "/message/content"),
        (
            "/api/generate",
            r#"{"model":"fake/m1","prompt":"hi","stream":false}"#,
            "/response",
        ),
    ] {
        let (call, reply) = up
            .exchange(g.post(path, body), upstream::json_reply(ANSWER))
            .await;
        assert!(call.uri.path().ends_with(CHAT));
        let sent: Value = serde_json::from_slice(&call.body).unwrap();
        assert_eq!(sent["model"], "m1");
        assert_eq!(sent["messages"][0]["content"], "hi");
        assert_ne!(sent["stream"], true);
        assert_eq!(reply.status(), 200);
        let v: Value = reply.json().await.unwrap();
        assert_eq!(v.pointer(field), Some(&json!("hello")));
        assert_eq!(v["model"], "fake/m1");
        assert_eq!(v["prompt_eval_count"], 8);
        assert_eq!(v["eval_count"], 3);
        assert_eq!(v["done"], true);
    }
    for cancel in [false, true] {
        let (stream, events) = upstream::stream_reply();
        let (call, mut reply) = up.exchange(g.post("/api/generate", PROMPT), stream).await;
        let sent: Value = serde_json::from_slice(&call.body).unwrap();
        assert_eq!(sent["stream"], true);
        assert_eq!(sent["stream_options"]["include_usage"], true);
        assert_eq!(reply.status(), 200);
        assert!(
            reply.headers()["content-type"]
                .to_str()
                .unwrap()
                .starts_with("application/x-ndjson")
        );
        let first = timeout(Duration::from_secs(5), async {
            let mut buf = vec![];
            while !buf.contains(&b'\n') {
                buf.extend_from_slice(&reply.chunk().await.unwrap().unwrap());
            }
            serde_json::from_slice::<Value>(&buf).unwrap()
        })
        .await
        .unwrap();
        assert_eq!(first["done"], false);
        assert_eq!(first["response"], "hi");
        if cancel {
            drop(reply);
            timeout(Duration::from_secs(5), events.closed())
                .await
                .unwrap();
        } else {
            events.send(Ok(upstream::END)).await.unwrap();
            drop(events);
            let last: Value = reply.json().await.unwrap();
            assert_eq!(last["done_reason"], "stop");
            assert_eq!(last["done"], true);
        }
    }
    drop(g);
    up.stop().await;
}
