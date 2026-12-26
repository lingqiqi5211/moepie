use crate::{Gateway, Sockets, chat};
use axum::{Json, Router, body::to_bytes, extract::State, http::HeaderMap};
use serde_json::{Value, json};
use std::future::IntoFuture;

async fn tool_loop(id: &str, name: &str, translated: bool) -> Value {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let config = json!({"providers":[{"id":id,"models":[name],"chat":url,"key":"fixture"}]});
    let catalog =
        moepie_core::providers::GatewayConfig::parse(config.to_string().as_bytes()).unwrap();
    let g = Gateway::new(
        catalog,
        Sockets::default(),
        reqwest::Client::builder().no_proxy().build().unwrap(),
    );
    let (tx, mut seen) = tokio::sync::mpsc::channel(2);
    let service = Router::new().fallback(move |Json(v): Json<Value>| {
        tx.try_send(v).unwrap();
        async {
            Json(json!({"id":"reply","choices":[{"index":0,"message":{"role":"assistant","reasoning_content":"saved step","tool_calls":[{"type":"function","id":"a","function":{"name":"read","arguments":"{}"}}]},"finish_reason":"tool_calls"}]}))
        }
    });
    let task = tokio::spawn(axum::serve(listener, service).into_future());
    let model = format!("{id}/{name}");
    let user = json!({"role":"user","content":"hello"});
    let post = async |body: String| {
        let bytes = body.into();
        let r = if translated {
            chat::turn(
                g.clone(),
                "127.0.0.1".parse().unwrap(),
                HeaderMap::new(),
                bytes,
                None,
            )
            .await
        } else {
            chat::forward(State(g.clone()), HeaderMap::new(), Ok(bytes)).await
        };
        let status = r.status();
        let bytes = to_bytes(r.into_body(), 65536).await.unwrap();
        let json: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(status, 200, "{json}");
        json
    };
    let second = if translated {
        let r = post(json!({"model":model,"input":"hello"}).to_string()).await;
        let call = r["output"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["type"] == "function_call")
            .unwrap();
        assert_eq!(call["call_id"], "a");
        // Resend the expanded turn without its reasoning item, so only the
        // recall store can supply it. Keep Input::fresh's exact item bytes.
        let item = moepie_protocol::continuation::Input::parse(br#"{"input":"hello"}"#)
            .unwrap()
            .fresh()
            .unwrap();
        format!(
            r#"{{"model":"{model}","input":[{},{call},{{"type":"function_call_output","call_id":"a","output":"ok"}}]}}"#,
            item.bytes()
        )
    } else {
        let r = post(json!({"model":model,"messages":[user]}).to_string()).await;
        let calls = &r["choices"][0]["message"]["tool_calls"];
        assert_eq!(calls[0]["id"], "a");
        json!({"model":model,"messages":[user,{"role":"assistant","tool_calls":calls},{"role":"tool","tool_call_id":"a","content":"ok"}]}).to_string()
    };
    post(second).await;
    task.abort();
    let _ = task.await;
    assert_eq!(seen.try_recv().unwrap()["model"], name);
    let body = seen.try_recv().unwrap();
    assert_eq!(body["messages"][2]["content"], "ok");
    body["messages"][1]["reasoning_content"].clone()
}

#[tokio::test]
async fn provider_id_cannot_enable_reasoning_recall() {
    assert_eq!(tool_loop("deepseek", "gpt-4o", false).await, Value::Null);
}

#[tokio::test]
async fn whole_chat_and_translated_tool_loops_restore_reasoning() {
    for translated in [false, true] {
        assert_eq!(
            tool_loop("relay", "deepseek-v4", translated).await,
            "saved step"
        );
    }
}
