use super::{
    program::{self, BLOCK, FIRST, FIRST_REPLY, NEXT, NEXT_REPLY},
    setup,
    tools::{Gateway, MODEL, WAIT, bind, decode_reply, workspaces},
};
use moepie_core::gateway_settings::GatewaySettings;
use serde_json::{Value, json};
use std::path::Path;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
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

pub(super) async fn images() {
    let (temp, _) = setup();
    let root = temp.path();
    let witness = bind().await;
    program::witness_port(root, witness.local_addr().unwrap().port());
    super::images::enable(root);
    let gateway = Gateway::start(
        root,
        GatewaySettings::default(),
        program::install(root, false),
    )
    .await;
    let first = json!({"role":"user", "content":super::images::content(false)});
    let mut child = expect_child(&witness, reply(&gateway, json!([first]), FIRST_REPLY)).await;
    gone(&mut child).await;
    // Keep the session alive. Its prompt files must already be gone.
    super::images::assert_cleaned(root);
    let follow = json!({"role":"user", "content":super::images::content(true)});
    let next = json!([first, {"role":"assistant", "content":FIRST_REPLY}, follow]);
    let mut child = expect_child(&witness, reply(&gateway, next, NEXT_REPLY)).await;
    gone(&mut child).await;
    super::images::assert_cleaned(root);
    gateway.shutdown().await;
    assert_eq!(workspaces(root), 0);
    temp.close().unwrap();
}

pub(super) async fn quota(print: bool) {
    use moepie_core::usage::{Filter, Ledger, Page, SqliteLedger};

    let (temp, _) = setup();
    let root = temp.path();
    let witness = bind().await;
    program::witness_port(root, witness.local_addr().unwrap().port());
    let gateway = Gateway::with_accounts(
        root,
        GatewaySettings {
            claude_print_mode: print,
            ..Default::default()
        },
        program::install(root, print),
        json!([super::row("a"), super::row("b")]),
        Some(json!({"me@example.invalid":80,"me@example.invalid · b":80})),
    )
    .await;
    // Print reports a limit before a successful reply. Interactive reports the
    // same window in an API error. Both readings must affect the next request.
    let expected = if print { 200 } else { 400 };
    // A failed interactive call can try both accounts. Pin only the first
    // request so the second one has to use the newly reported window.
    for &account in b"ab" {
        // Keep interactive errors buffered. On a slow terminal a streaming
        // keepalive can commit HTTP 200 before the error arrives.
        let call = request(
            &gateway,
            json!([user(&format!("{FIRST} {}", program::QUOTA))]),
            print,
        );
        let call = if account == b'a' {
            call.header("x-magpie-account", "claude/a")
        } else {
            call
        };
        // A Windows job teardown can reset the socket and discard unread
        // bytes. Verify the child's actual account before it reports usage.
        let identify = async {
            let (mut child, _) = witness.accept().await.unwrap();
            assert_eq!(child.read_u8().await.unwrap(), account);
            child.write_u8(b'!').await.unwrap();
            child
        };
        let reply = async {
            let response = call.send().await.unwrap();
            let status = response.status();
            let body = response.text().await.unwrap();
            assert_eq!(status.as_u16(), expected, "{body}");
            if print {
                assert_eq!(decode_reply(&body)["content"][0]["text"], FIRST_REPLY);
            }
        };
        let (child, ()) = tokio::join!(timeout(WAIT, identify), reply);
        let mut child = child.unwrap();
        gone(&mut child).await;
    }
    let capped = request(&gateway, json!([user(FIRST)]), print)
        .send()
        .await
        .unwrap();
    let status = capped.status();
    let body = capped.text().await.unwrap();
    gateway.shutdown().await;
    assert_eq!(status, reqwest::StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert!(body.contains("usage cap reached"), "{body}");
    assert!(futures_util::poll!(Box::pin(witness.accept())).is_pending());
    assert_eq!(workspaces(root), 0);
    let ledger = SqliteLedger::open(&root.join("v2")).unwrap();
    let rows = ledger
        .requests(&Filter::default(), &Page::default())
        .unwrap();
    assert_eq!(rows.items.len(), 3);
    let blocked = rows.items.iter().find(|r| r.record.tries == 0).unwrap();
    assert_eq!(blocked.record.status, 429);
    assert!(blocked.record.provider_account.is_empty());
    assert_eq!((blocked.record.input, blocked.record.output), (0, 0));
    let mut calls = rows
        .items
        .iter()
        .filter(|r| r.record.tries != 0)
        .map(|r| {
            let row = &r.record;
            assert_eq!(row.tries, 1);
            assert_eq!(row.status, i64::from(expected));
            assert_eq!((row.input, row.output), if print { (7, 3) } else { (0, 0) });
            row.provider_account.as_str()
        })
        .collect::<Vec<_>>();
    calls.sort_unstable();
    assert_eq!(calls, ["me@example.invalid", "me@example.invalid · b"]);
    ledger.close().unwrap();
    temp.close().unwrap();
}

pub(super) async fn quota_cards() {
    let (temp, _) = setup();
    let root = temp.path();
    let mode = root.join("f1a-usage-mode");
    let calls = root.join("f1a-usage-calls");
    std::fs::write(&mode, "good").unwrap();
    let gateway = Gateway::start(
        root,
        GatewaySettings::default(),
        program::install(root, true),
    )
    .await;
    let base = format!(
        "{}/v1/magpie/quotas",
        gateway.endpoint.strip_suffix("/v1/messages").unwrap()
    );
    let get = |suffix| gateway.client.get(format!("{base}{suffix}"));
    async fn read(request: reqwest::RequestBuilder) -> Value {
        request
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()
    }
    let cold = read(get("/cards")).await;
    assert_eq!(cold["data"], json!([]));
    assert!(!calls.exists());

    let refreshed = read(
        gateway
            .client
            .post(format!("{base}/refresh?provider=claude")),
    )
    .await;
    let cached = read(get("/cards")).await;
    for body in [refreshed, cached] {
        let card = &body["data"][0];
        assert_eq!(card["pin"], "claude/a");
        assert_eq!(card["windows"][0]["used"], 28.0, "{body}");
    }
    assert_eq!(std::fs::read_to_string(&calls).unwrap(), "a good\n");
    let saved = timeout(WAIT, async {
        let mut retry = tokio::time::interval(std::time::Duration::from_millis(10));
        loop {
            retry.tick().await;
            match std::fs::read_to_string(root.join("quotas.json")) {
                Ok(saved) => break saved,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                Err(e) => panic!("quota fixture file: {e}"),
            }
        }
    })
    .await
    .unwrap();
    std::fs::write(&mode, "temporary").unwrap();
    let kept = read(get("")).await;
    assert_eq!(kept["data"][0]["windows"][0]["used"], 28.0);
    assert!(kept["data"][0]["asOf"].is_string());
    std::fs::write(&mode, "denied").unwrap();
    let denied = read(get("")).await;
    let last = read(get("/cards")).await;
    gateway.shutdown().await;

    assert_eq!(
        std::fs::read_to_string(&calls).unwrap(),
        "a good\na temporary\na denied\n"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("quotas.json")).unwrap(),
        saved
    );
    assert!(!saved.contains("test-a"));
    for body in [denied, last] {
        let card = &body["data"][0];
        assert_eq!(card["pin"], "claude/a");
        assert_eq!(card["error"], "quota sign-in refused");
        assert_eq!(card["windows"], json!([]));
        assert!(!body.to_string().contains("test-a"));
    }
    assert!(
        std::fs::read_dir(root.join("claude-accounts"))
            .unwrap()
            .all(|entry| {
                !entry
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with("usage-")
            })
    );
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
    let mut response = request(&gateway, json!([user(BLOCK)]), true)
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

fn request(gateway: &Gateway, messages: Value, stream: bool) -> reqwest::RequestBuilder {
    gateway.client.post(&gateway.endpoint)
        .header("anthropic-version", "2023-06-01")
        .header("x-session-id", "synthetic-process-conversation")
        .json(&json!({"model":format!("claude/{MODEL}"), "max_tokens":30, "stream":stream, "messages":messages}))
}

async fn reply(gateway: &Gateway, turns: Value, expected: &str) {
    let response = request(gateway, turns, true).send().await.unwrap();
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
