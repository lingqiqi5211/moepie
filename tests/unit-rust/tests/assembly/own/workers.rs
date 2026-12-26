use super::*;
use moepie_gateway::{Gateway, Services, live::Frame, routes};

#[tokio::test(flavor = "current_thread")]
async fn review_blocking_inventory() {
    let io = std::thread::current().id();
    let frame = Arc::new(Frame::explicit(Default::default()));
    let g = Gateway::listen(
        move || {
            assert_ne!(std::thread::current().id(), io, "ran on the IO thread");
            frame.clone()
        },
        Default::default(),
        client(),
        Services::memory(Arc::new(SystemClock)),
    );
    let peer = socket().await;
    let addr = address(&peer);
    let app = routes(g).into_make_service_with_connect_info::<SocketAddr>();
    let server = tokio::spawn(async move { axum::serve(peer, app).await.unwrap() });
    let http = client();
    for path in [
        "/",
        "/v1/models",
        "/models",
        "/v1beta/models",
        "/api/tags",
        "/v1/magpie/quotas",
    ] {
        expect(http.get(format!("http://{addr}{path}")), 200).await;
    }
    for path in ["/api/chat", "/api/generate", "/api/show"] {
        let post = http
            .post(format!("http://{addr}{path}"))
            .json(&json!({"model":"absent"}));
        assert_eq!(reply(post, 404).await["error"], "model not found");
    }
    server.abort();
}

#[tokio::test]
async fn isolated_workers() {
    let g = Gateway::listen(
        || panic!("fixture: unavailable generation"),
        Default::default(),
        client(),
        Services::memory(Arc::new(SystemClock)),
    );
    let peer = socket().await;
    let addr = address(&peer);
    let app = routes(g).into_make_service_with_connect_info::<SocketAddr>();
    let server = tokio::spawn(async move { axum::serve(peer, app).await.unwrap() });
    let http = client();
    let get = |path: &str| http.get(format!("http://{addr}{path}"));
    assert_eq!(reply(get("/api/version"), 200).await["version"], "0.12.6");
    for path in [
        "/v1/models",
        "/models",
        "/v1beta/models",
        "/api/tags",
        "/v1/magpie/quotas",
    ] {
        assert!(reply(get(path), 503).await["error"]["message"].is_string());
    }
    server.abort();
}
