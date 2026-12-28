use super::{
    program::{self, BLOCK, FIRST, FIRST_REPLY, NEXT, NEXT_REPLY},
    setup,
    tools::{Gateway, MODEL, WAIT, bind, decode_reply, workspaces},
};
use moepie_core::gateway_settings::GatewaySettings;
use serde_json::{Value, json};
use std::path::Path;
use tokio::{
    io::AsyncReadExt,
    net::{TcpListener, TcpStream},
    time::timeout,
};

pub(super) async fn resume(print: bool) {
    let (temp, _) = setup();
    let root = temp.path();
    let witness = bind().await;
    program::witness_port(root, witness.local_addr().unwrap().port());
    let settings = GatewaySettings {
        claude_print_mode: print,
        claude_runs_most: 1,
        ..Default::default()
    };
    let gateway = Gateway::start(root, settings, program::install(root, print)).await;
    let mut first =
        expect_child(&witness, reply(&gateway, json!([user(FIRST)]), FIRST_REPLY)).await;
    gone(&mut first).await;
    let next = json!([user(FIRST), {"role":"assistant","content":FIRST_REPLY}, user(NEXT)]);
    let mut second = expect_child(&witness, reply(&gateway, next, NEXT_REPLY)).await;
    gateway.shutdown().await;
    gone(&mut second).await;
    assert_eq!(workspaces(root), 0);
    temp.close().unwrap();
}

pub(super) async fn disconnect() {
    let (temp, _) = setup();
    let root = temp.path();
    let witness = bind().await;
    program::witness_port(root, witness.local_addr().unwrap().port());
    let settings = GatewaySettings {
        claude_print_mode: true,
        ..Default::default()
    };
    let gateway = Gateway::start(root, settings, program::install(root, true)).await;
    let mut response = request(&gateway, json!([user(BLOCK)]))
        .send()
        .await
        .unwrap();
    assert!(response.status().is_success(), "{}", response.status());
    let (mut process, _) = timeout(WAIT, witness.accept()).await.unwrap().unwrap();
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.unwrap() {
        body.extend_from_slice(&chunk);
        if String::from_utf8_lossy(&body).contains("synthetic before cancellation") {
            break;
        }
    }
    assert!(String::from_utf8_lossy(&body).contains("synthetic before cancellation"));
    drop(response);
    gone(&mut process).await;
    workspace_removed(root).await;
    gateway.shutdown().await;
    temp.close().unwrap();
}

fn user(text: &str) -> Value {
    json!({"role":"user","content":text})
}

fn request(gateway: &Gateway, messages: Value) -> reqwest::RequestBuilder {
    gateway.client.post(&gateway.endpoint)
        .header("anthropic-version", "2023-06-01")
        .header("x-session-id", "synthetic-process-conversation")
        .json(&json!({"model":format!("claude/{MODEL}"), "max_tokens":30, "stream":true, "messages":messages}))
}

async fn reply(gateway: &Gateway, turns: Value, expected: &str) {
    let response = request(gateway, turns).send().await.unwrap();
    let status = response.status();
    let body = response.text().await.unwrap();
    assert!(status.is_success(), "{status}: {body}");
    let value = decode_reply(&body);
    assert_eq!(value["content"][0]["text"], expected, "{body}");
}

async fn expect_child(witness: &TcpListener, reply: impl Future<Output = ()>) -> TcpStream {
    let (connection, ()) = tokio::join!(timeout(WAIT, witness.accept()), reply);
    connection.unwrap().unwrap().0
}

async fn gone(stream: &mut TcpStream) {
    let read = timeout(WAIT, stream.read(&mut [0])).await.unwrap();
    match read {
        Ok(0) => (),
        Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => (),
        other => panic!("synthetic process did not close its witness socket: {other:?}"),
    }
}

async fn workspace_removed(root: &Path) {
    timeout(WAIT, async {
        while workspaces(root) != 0 {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}
