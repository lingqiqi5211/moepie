use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use tokio::{net::TcpStream, time::timeout};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async,
    tungstenite::{Error, Message, client::IntoClientRequest},
};

use super::{Cases, Gateway, Upstream, Value, json, protocols::Protocol::Responses, reply};

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

fn create(text: &str) -> Value {
    json!({"type":"response.create", "model":Responses.model(), "stream":true, "store":false,
        "input":[{"type":"message","role":"user","content":[{"type":"input_text","text":text}]}]})
}

async fn turn(ws: &mut Socket, body: Value) -> Vec<Value> {
    ws.send(Message::text(body.to_string())).await.unwrap();
    let mut frames = vec![];
    for _ in 0..32 {
        let msg = ws.next().await.unwrap().unwrap();
        if msg.is_ping() || msg.is_pong() {
            continue;
        }
        let v: Value = serde_json::from_str(msg.to_text().unwrap()).unwrap();
        let end = matches!(
            v["type"].as_str(),
            Some("error" | "response.completed" | "response.failed" | "response.incomplete")
        );
        frames.push(v);
        if end {
            return frames;
        }
    }
    panic!("missing terminal WebSocket event");
}

pub(super) async fn responses(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    timeout(Duration::from_secs(20), exercise(g, up, cases))
        .await
        .expect("stalled Responses WebSocket");
}

async fn exercise(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    let url = format!("ws://{}/v1/responses", g.address());
    for origin in [
        "null",
        "https://example.invalid",
        "http://evil.localhost:3425",
    ] {
        let mut req = url.clone().into_client_request().unwrap();
        req.headers_mut().insert("origin", origin.parse().unwrap());
        let denied = connect_async(req).await.unwrap_err();
        assert!(
            matches!(denied, Error::Http(ref r) if r.status()==403),
            "{denied}"
        );
        cases.record(format!("WS reject {origin}"));
    }
    let (mut ws, handshake) = connect_async(url).await.unwrap();
    assert_eq!(handshake.status(), 101);
    let mut warm = create("first");
    warm["generate"] = json!(false);
    let frames = turn(&mut ws, warm).await;
    assert_eq!(frames.len(), 2);
    assert_eq!(frames[0]["type"], "response.created");
    assert_eq!(frames[1]["type"], "response.completed");
    let id = frames[1]["response"]["id"].as_str().unwrap();
    up.assert_idle();
    cases.record("WS local warmup".into());
    let (mut other, _) = connect_async(format!("ws://{}/responses", g.address()))
        .await
        .unwrap();
    for (previous, case) in [("resp_absent", "absent"), (id, "another socket")] {
        let mut req = create("second");
        req["previous_response_id"] = json!(previous);
        let failed = turn(&mut other, req).await;
        let last = failed.last().unwrap();
        assert_eq!(last["type"], "error");
        assert_eq!(last["status"], 400);
        assert_eq!(last["error"]["code"], "previous_response_not_found");
        up.assert_idle();
        cases.record(format!("WS previous from {case}"));
    }
    let mut next = create("second");
    next["previous_response_id"] = json!(id);
    let (call, result) = tokio::join!(up.answer(Responses.mock(true)), turn(&mut ws, next));
    let body: Value = serde_json::from_slice(&call.body).unwrap();
    assert_eq!(call.uri, "/v1/responses");
    assert_eq!(body["input"][0]["content"][0]["text"], "first");
    assert_eq!(body["input"][1]["content"][0]["text"], "second");
    assert!(body.get("previous_response_id").is_none());
    assert_eq!(result[0]["type"], "response.created");
    assert!(
        result
            .iter()
            .any(|v| v["type"] == "response.output_text.delta" && v["delta"] == "hello!")
    );
    assert_eq!(result.last().unwrap()["type"], "response.completed");
    cases.record("WS warmup continuation via upstream SSE".into());
    let bad = reply(
        400,
        "application/json",
        r#"{"error":{"type":"invalid_request_error","code":"context_length_exceeded","message":"too long for this model"}}"#,
    );
    let (_, result) = tokio::join!(up.answer(bad), turn(&mut other, create("overlong")));
    let last = result.last().unwrap();
    assert_eq!(last["type"], "error");
    assert_eq!(last["status"], 400);
    assert!(
        last["error"]["message"]
            .as_str()
            .unwrap()
            .contains("too long")
    );
    cases.record("WS upstream HTTP error frame".into());
    let (_, result) = tokio::join!(
        up.answer(Responses.mock(true)),
        turn(&mut other, create("short"))
    );
    assert_eq!(result.last().unwrap()["type"], "response.completed");
    cases.record("WS alias usable after refusal".into());
    other.close(None).await.unwrap();
    ws.close(None).await.unwrap();
    up.assert_idle();
}
