//! The upstream acknowledges each request before the test advances the clock.
//! Never let an idle loopback socket advance the client's timeouts.
use super::*;
use tokio::sync::{mpsc, oneshot};

type Gate = oneshot::Sender<()>;
struct Check {
    arrived: mpsc::UnboundedReceiver<Gate>,
    reply: tokio::task::JoinHandle<reqwest::Response>,
    finish: watch::Sender<()>,
}

async fn check(streaming: bool, test: impl AsyncFnOnce(Check)) {
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config = json!({"providers":[{"id":"p", "models":["m"],
        "chat":format!("http://{}/v1", upstream.local_addr().unwrap())}]});
    // Exercise the two last-lane retries independently of additional patience rounds.
    let mut config = GatewayConfig::parse(config.to_string().as_bytes()).unwrap();
    config.providers.providers[0].options.patience_seconds = -1;
    let app = moepie_gateway::router(config).unwrap();
    let gateway = TcpListener::bind("127.0.0.1:0").await.unwrap();
    for server in [&upstream, &gateway] {
        assert!(!matches!(server.local_addr().unwrap().port(), 3425 | 3430));
    }
    let url = format!(
        "http://{}/v1/chat/completions",
        gateway.local_addr().unwrap()
    );
    let (finish, ready) = watch::channel(());
    let (started, arrived) = mpsc::unbounded_channel();
    let mock = Router::new().route(
        "/v1/chat/completions",
        post(move || {
            let mut ready = ready.clone();
            let (release, gate) = oneshot::channel();
            started.send(release).unwrap();
            async move {
                let _ = gate.await;
                let first = stream::once(async { Ok::<_, Infallible>(": first\n\n") });
                let last = stream::once(async move {
                    let _ = ready.changed().await;
                    Ok::<_, Infallible>("data: [DONE]\n\n")
                });
                Response::builder()
                    .header("content-type", "text/event-stream")
                    .body(Body::from_stream(first.chain(last)))
                    .unwrap()
            }
        }),
    );
    let (release, gate) = std::sync::mpsc::channel::<()>();
    let watchdog = tokio::task::spawn_blocking(move || gate.recv_timeout(Duration::from_secs(10)));
    time::pause();
    let _paused = Paused;
    let reply = tokio::spawn(async move {
        reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .post(url)
            .json(&json!({"model":"p/m", "stream":streaming}))
            .send()
            .await
            .unwrap()
    });
    let service = app.into_make_service_with_connect_info::<SocketAddr>();
    tokio::select! {
        _ = axum::serve(upstream, mock).into_future() => panic!("mock stopped"),
        _ = axum::serve(gateway, service).into_future() => panic!("gateway stopped"),
        _ = watchdog => panic!("relay stalled"),
        _ = test(Check { arrived, reply, finish }) => (),
    }
    drop(release);
}

async fn advance(ms: u64) {
    time::advance(Duration::from_millis(ms)).await;
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
}

#[tokio::test]
async fn slow_provider_can_think_before_sending_headers() {
    check(true, async |mut c| {
        let first = c.arrived.recv().await.unwrap();
        advance(2999).await;
        assert!(!c.reply.is_finished());
        advance(3).await;
        let mut reply = c.reply.await.unwrap();
        assert_eq!(reply.status(), 200);
        assert_eq!(reply.chunk().await.unwrap().unwrap(), ": keepalive\n");
        for _ in 0..2 {
            advance(4999).await;
            assert!(futures_util::poll!(std::pin::pin!(reply.chunk())).is_pending());
            advance(3).await;
            assert_eq!(reply.chunk().await.unwrap().unwrap(), ": keepalive\n");
        }
        advance(285_000).await;
        assert_eq!(reply.chunk().await.unwrap().unwrap(), ": keepalive\n");
        advance(5500).await;
        advance(295_000).await;
        first.send(()).unwrap();
        c.finish.send(()).unwrap();
        assert_eq!(reply.text().await.unwrap(), ": first\n\ndata: [DONE]\n\n");
        assert!(c.arrived.is_empty());
    })
    .await;
}

#[tokio::test]
async fn no_response_headers_in_ten_minutes_times_out() {
    for streaming in [true, false] {
        check(streaming, async |mut c| {
            for attempt in 0..3 {
                let mut gate = c.arrived.recv().await.unwrap();
                if streaming && attempt == 0 {
                    advance(3002).await;
                    advance(598_000).await;
                } else {
                    advance(601_000).await;
                }
                gate.closed().await;
                if attempt < 2 {
                    advance(5000).await;
                }
            }
            let reply = c.reply.await.unwrap();
            assert_eq!(reply.status(), if streaming { 200 } else { 504 });
            let text = tokio::select! {
                text = reply.text() => text.unwrap(),
                extra = c.arrived.recv() => panic!("unexpected fourth attempt: {extra:?}"),
            };
            assert_eq!(text.starts_with(": keepalive\n"), streaming, "{text}");
            let frame = text
                .lines()
                .filter_map(|line| line.strip_prefix("data: "))
                .find(|payload| payload.contains("\"error\""))
                .unwrap_or(&text);
            let data: serde_json::Value = serde_json::from_str(frame).unwrap();
            assert_eq!(data["error"]["message"], "provider timed out", "{text}");
            assert!(c.arrived.is_empty());
        })
        .await;
    }
}

#[tokio::test]
async fn the_header_deadline_does_not_cut_off_an_open_stream() {
    check(true, async |mut c| {
        c.arrived.recv().await.unwrap().send(()).unwrap();
        let mut reply = c.reply.await.unwrap();
        assert_eq!(reply.status(), 200);
        assert_eq!(reply.chunk().await.unwrap().unwrap(), ": first\n\n");
        advance(601_000).await;
        c.finish.send(()).unwrap();
        assert_eq!(reply.text().await.unwrap(), "data: [DONE]\n\n");
    })
    .await;
}
