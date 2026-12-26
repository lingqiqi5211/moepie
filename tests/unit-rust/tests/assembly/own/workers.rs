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
async fn quota_wait_deadlines() {
    for (method, path, seconds) in [
        (Method::GET, "quotas", 12),
        (Method::POST, "quotas/refresh", 30),
    ] {
        let started = Arc::new(tokio::sync::Notify::new());
        let entered = started.clone();
        let (release, hold) = std::sync::mpsc::channel();
        let hold = std::sync::Mutex::new(hold);
        let frame = Arc::new(Frame::explicit(Default::default()));
        let g = Gateway::listen(
            move || {
                entered.notify_one();
                let _ = hold.lock().unwrap().recv_timeout(Duration::from_secs(10));
                frame.clone()
            },
            Default::default(),
            client(),
            Services::memory(Arc::new(SystemClock)),
        );
        let peer = socket().await;
        let url = format!("http://{}{ROOT}{path}", address(&peer));
        let app = routes(g).into_make_service_with_connect_info::<SocketAddr>();
        let server = tokio::spawn(async move { axum::serve(peer, app).await.unwrap() });
        let request = client()
            .request(method, url)
            .timeout(Duration::from_secs(60));
        let result = tokio::spawn(request.send());
        timeout(Duration::from_secs(5), started.notified())
            .await
            .unwrap();
        // The blocked worker prevents automatic time jumps. Resume before I/O.
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(seconds + 1)).await;
        tokio::time::resume();
        let r = timeout(Duration::from_secs(3), result)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(r.status(), 503);
        assert!(r.json::<Value>().await.unwrap()["error"]["message"].is_string());
        release.send(()).unwrap();
        server.abort();
    }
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
