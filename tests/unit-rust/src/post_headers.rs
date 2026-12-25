use super::*;

#[test]
fn socket_post_keeps_only_session_and_protocol_fields() {
    let mut input = HeaderMap::new();
    let keep = [
        "x-claude-code-agent-id",
        "x-claude-code-parent-agent-id",
        "x-codex-turn-metadata",
        "x-opencode-session-id",
        "x-parent-session-id",
        "x-magpie-session",
        "x-deepseek-harness-session-id",
        "session_id",
        "x-opencode-project",
        "user-agent",
        "originator",
        "thread-id",
        "x-openai-subagent",
        "x-bili-plugin",
        "anthropic-version",
        "anthropic-beta",
    ];
    let drop = [
        "authorization",
        "cookie",
        "x-api-key",
        "proxy-authorization",
        "sec-websocket-key",
        "sec-websocket-extensions",
        "sec-websocket-protocol",
        "openai-beta",
        "x-codex-authorization",
        "x-codex-turn-state",
        "x-openai-codex-luna-reserve",
        "x-unknown",
    ];
    for key in keep.into_iter().chain(drop) {
        input.insert(key, "fixture".parse().unwrap());
    }
    let result = post_headers(&input, None);
    for k in keep {
        assert_eq!(result[k], "fixture");
    }
    assert_eq!(result.len(), keep.len() + 2);
    assert_eq!(result["content-type"], "application/json");
    assert_eq!(result["accept"], "text/event-stream");
}

#[test]
fn missing_call_id_cannot_commit_an_interrupted_step() {
    let mut out = Output::default();
    for item in [
        json!({"type":"function_call","call_id":"ok"}),
        json!({"type":"reasoning","id":"not-delivered"}),
        json!({"type":"custom_tool_call","id":"item-only"}),
        json!({"type":"function_call","call_id":""}),
    ] {
        out.delivered
            .push(serde_json::value::to_raw_value(&item).unwrap());
    }
    let keep = out.interrupted();
    assert_eq!(keep.count, 1);
    assert_eq!(
        serde_json::from_str::<Value>(keep.bytes()).unwrap()["call_id"],
        "ok"
    );
}

#[tokio::test]
async fn queue_limit_counts_all_frames_and_allows_exactly_the_budget() {
    use axum::{Router, routing::get};
    use futures_util::SinkExt;
    use tokio_tungstenite::{connect_async, tungstenite::Message as Wire};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = tokio::sync::oneshot::channel();
    let tx = std::sync::Arc::new(std::sync::Mutex::new(Some(tx)));
    let app = Router::new().route(
        "/",
        get(move |ws: WebSocketUpgrade| {
            let tx = tx.lock().unwrap().take().unwrap();
            async move {
                ws.on_upgrade(move |socket| async move {
                    // Model the bytes already waiting without allocating half a GiB.
                    let mut s = Session {
                        socket,
                        queued: VecDeque::new(),
                        queued_bytes: BODY_LIMIT - 256,
                        held: VecDeque::new(),
                    };
                    let result = s.wait(&[], std::future::pending::<()>()).await;
                    let _ = tx.send((
                        matches!(result, Err(End::Close(1009, "queued requests too large"))),
                        s.queued_bytes,
                        s.queued.len(),
                    ));
                })
            }
        }),
    );
    let handle = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (mut ws, _) = connect_async(format!("ws://{addr}/")).await.unwrap();
    for n in [128, 128, 1] {
        ws.send(Wire::text("a".repeat(n))).await.unwrap();
    }
    drop(ws);
    let answer = timeout(Duration::from_secs(5), rx).await;
    handle.abort();
    let _ = handle.await;
    assert_eq!(answer.unwrap().unwrap(), (true, BODY_LIMIT, 2));
}

#[test]
fn lite_marker_in_turn_metadata_becomes_a_header() {
    let key = "ws_request_header_x_openai_internal_codex_responses_lite";
    for (value, lite) in [
        (json!("true"), true),
        (json!(true), true),
        (json!("false"), false),
        (json!(1), false),
    ] {
        let meta = json!({key:value}).to_string();
        let h = post_headers(&HeaderMap::new(), Some(&meta));
        assert_eq!(h.contains_key(quirks::LITE), lite);
    }
}
