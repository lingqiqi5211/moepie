use super::*;

fn relay(s: &TestSandbox, base: &str, configure: impl FnOnce(&mut ProviderSettings)) {
    assert!(!base.ends_with(":3425") && !base.ends_with(":3430"));
    let mut p = ProviderSettings::new("relay");
    p.endpoints.chat = Some(format!("{base}/v1"));
    p.add_key("synthetic-probe", None).unwrap();
    configure(&mut p);
    providers(s).insert(p).unwrap();
}

#[tokio::test]
async fn only_an_answer_before_an_error_makes_a_stream_usable() {
    let cases = [
        (r#"{"choices":[]}"#, false),
        (
            r#"{"choices":[{"delta":{"role":"assistant","content":"","tool_calls":[]}}]}"#,
            false,
        ),
        (r#"{"choices":[{"delta":{"content":null}}]}"#, false),
        (r#"{"type":"other.delta"}"#, false),
        (r#"{"type":"response.created"}"#, false),
        (r#"{"type":"response.output_item.added"}"#, true),
        (r#"{"type":"response.reasoning_summary_text.delta"}"#, true),
        (r#"{"type":"content_block_start"}"#, true),
        (r#"{"type":"content_block_delta"}"#, true),
        (r#"{"choices":[{"delta":{"reasoning":"x"}}]}"#, true),
        (
            r#"{"choices":[{"delta":{}},{"delta":{"reasoning_content":"x"}}]}"#,
            true,
        ),
        (
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0}]}}]}"#,
            true,
        ),
    ];
    let upstream = server::Server::new(cases.map(|(event, _)| {
        server::ok(&format!(
            "data: {event}\n\ndata: {{\"error\":\"denied\"}}\n\n"
        ))
    }))
    .await;
    let base = upstream.base.clone();
    tokio::task::spawn_blocking(move || {
        let s = fixture();
        relay(&s, &base, |_| {});
        for (event, ok) in cases {
            let result = run(s.home(), &["provider", "test", "relay", "alpha"]);
            assert_eq!(result.is_ok(), ok, "{event}");
        }
    })
    .await
    .unwrap();
    assert_eq!(upstream.finish().await.len(), cases.len());
}

#[tokio::test]
async fn custom_headers_replace_defaults_and_remote_messages_get_a_version() {
    let upstream = server::Server::new([
        server::ok(r#"{"choices":[{"message":{"content":"yes"}}]}"#),
        server::ok(r#"{"content":[{"text":"yes"}]}"#),
    ])
    .await;
    let base = upstream.base.clone();
    tokio::task::spawn_blocking(move || {
        let s = fixture();
        relay(&s, &base, |p| {
            p.headers
                .insert("AuThoRization".into(), "Custom token".into());
            p.headers
                .insert("ACCEPT".into(), "application/custom".into());
        });
        assert!(invoke(&s, "provider test relay --as codex alpha").contains("✓ Chat"));
        let peer = fixture();
        relay(&peer, &base, |p| p.preset = Some("remote-magpie".into()));
        assert!(invoke(&peer, "provider test relay claude-small").contains("✓ Messages"));
    })
    .await
    .unwrap();
    let requests = upstream.finish().await;
    assert_eq!(requests[0].matches("authorization:").count(), 1);
    assert!(requests[0].contains("authorization: custom token\r\n"));
    assert!(!requests[0].contains("synthetic-probe"));
    assert_eq!(requests[0].matches("accept:").count(), 1);
    assert!(requests[0].contains("accept: application/custom\r\n"));
    assert!(requests[1].starts_with("post /v1/messages "));
    assert!(requests[1].contains("anthropic-version: 2023-06-01\r\n"));
}

#[tokio::test]
async fn decision_discovery_does_not_publish_a_listing() {
    let upstream = server::Server::new([server::ok(r#"{"data":[{"id":"jev-router"}]}"#)]).await;
    let base = upstream.base.clone();
    tokio::task::spawn_blocking(move || {
        let s = fixture();
        relay(&s, &base, |p| {
            p.endpoints.chat = None;
            p.decide = Some(format!("{base}/v1"));
        });
        let path = s.path("v2/providers.json");
        let before = fs::read(&path).unwrap();
        let msg = invoke(&s, "provider test relay");
        let cache = moepie_core::catalog::LiveCache::new(&s.path("v2"), "relay");
        assert!(!cache.path().exists());
        assert_eq!(fs::read(path).unwrap(), before);
        assert!(
            msg.contains("decide") && msg.contains("jev-router"),
            "{msg}"
        );
    })
    .await
    .unwrap();
    assert_eq!(upstream.finish().await.len(), 1);
}
#[tokio::test]
async fn decision_only_probes_require_a_system_one_answer() {
    let upstream = server::Server::new([
        server::ok(r#"{"answers":{"ok":true}}"#),
        server::ok(r#"{"answers":{}}"#),
        server::reply(401, r#"{"answers":{"ok":true}}"#),
    ])
    .await;
    let base = upstream.base.clone();
    tokio::task::spawn_blocking(move || {
        let s = fixture();
        relay(&s, &base, |p| {
            p.endpoints.chat = None;
            p.decide = Some(format!("{base}/v1"));
        });
        assert!(invoke(&s, "provider test relay relay/my-decider").contains("✓ decide"));
        for _ in 0..2 {
            assert!(run(s.home(), &["provider", "test", "relay", "my-decider"]).is_err());
        }
    })
    .await
    .unwrap();
    for request in upstream.finish().await {
        assert!(request.starts_with("post /v1/systemone "));
        assert!(request.contains("authorization: bearer synthetic-probe"));
    }
}

#[tokio::test]
async fn redirects_never_receive_probe_credentials() {
    use axum::{Router, http::HeaderMap, routing::any};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    assert!(!matches!(addr.port(), 3425 | 3430));
    let (tx, mut rx) = tokio::sync::mpsc::channel(2);
    let app = Router::new().route(
        "/destination",
        any(move |headers: HeaderMap| async move {
            tx.try_send(headers).unwrap();
            r#"{"choices":[{"message":{"content":"yes"}}]}"#
        }),
    );
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let upstream = server::Server::new([302, 307].map(|code| format!(
        "HTTP/1.1 {code} Redirect\r\nLocation: http://{addr}/destination\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    ))).await;
    let base = upstream.base.clone();
    tokio::task::spawn_blocking(move || {
        let s = fixture();
        relay(&s, &base, |_| {});
        for _ in 0..2 {
            let err = run(s.home(), &["provider", "test", "relay", "alpha"]).unwrap_err();
            assert_eq!(err.to_string(), "Provider test failed");
        }
    })
    .await
    .unwrap();
    let requests = upstream.finish().await;
    assert_eq!(requests.len(), 2);
    assert!(
        requests
            .iter()
            .all(|r| r.contains("authorization: bearer synthetic-probe"))
    );
    assert!(rx.try_recv().is_err(), "probe followed a redirect");
    task.abort();
    let _ = task.await;
}

#[tokio::test]
async fn answer_size_is_bounded_and_interrupted_streams_fail_before_an_answer() {
    let valid = r#"{"choices":[{"message":{"content":"ok"}}]}"#;
    let exact = format!("{valid}{}", " ".repeat(1024 * 1024 - valid.len()));
    let upstream = server::Server::new([
        server::ok(&exact),
        server::ok(&format!("{exact} ")),
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 800\r\nConnection: close\r\n\r\ndata: {\"choices\":[]}\n\ndata: {\"choices\":[{\"delta\":".into(),
    ]).await;
    let base = upstream.base.clone();
    tokio::task::spawn_blocking(move || {
        let s = fixture();
        relay(&s, &base, |_| {});
        assert!(invoke(&s, "provider test relay alpha").contains("✓ Chat"));
        for _ in 0..2 {
            let err = run(s.home(), &["provider", "test", "relay", "alpha"]).unwrap_err();
            assert_eq!(err.to_string(), "Provider test failed");
        }
    })
    .await
    .unwrap();
    assert_eq!(upstream.finish().await.len(), 3);
}

#[tokio::test]
async fn no_empty_model_post_after_an_empty_discovery() {
    use axum::{Router, routing::get};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::channel(4);
    let app = Router::new()
        .route("/v1/models", get(|| async { r#"{"data":[]}"# }))
        .fallback(move || async move {
            tx.try_send(()).unwrap();
            "{}"
        });
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    tokio::task::spawn_blocking(move || {
        let s = fixture();
        relay(&s, &format!("http://{addr}"), |_| {});
        let err = run(s.home(), &["provider", "test", "relay"]).unwrap_err();
        assert!(err.to_string().contains("no model to try"));
    })
    .await
    .unwrap();
    assert!(rx.try_recv().is_err());
    task.abort();
    let _ = task.await;
}
