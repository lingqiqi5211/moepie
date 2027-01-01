use super::*;
use axum::{
    Json, Router,
    http::{HeaderMap, Uri},
    routing::{get, post},
};
use std::sync::atomic::{AtomicUsize, Ordering};

#[tokio::test]
async fn f1b_peer_refresh_and_history_are_available_only_to_trusted_local_control() {
    let socket = socket().await;
    let addr = socket.local_addr().unwrap();
    let refreshed = Arc::new(AtomicUsize::new(0));
    let count = refreshed.clone();
    let app = Router::new().route("/edge/v1/magpie/quotas/cards", get(move || {
        let count = count.clone();
        async move { Json(json!({"data":[{"provider":"codex","name":"Codex","user":"synthetic user",
            "lastServedAt":"2030-02-03T12:34:56.123Z","last":true,
            "windows":[{"name":"5 hours","used":count.load(Ordering::SeqCst)}]}]})) }
    })).route("/edge/v1/magpie/limit", get(|| async { Json(json!({"limited":false})) }))
    .route("/edge/v1/magpie/quotas/refresh", post({
        let count = refreshed.clone();
        move |headers: HeaderMap, uri: Uri| {
            let count = count.clone();
            async move {
                assert_eq!(key(&headers), Some(FIRST));
                assert_eq!(uri.query(), Some("provider=codex&user=synthetic+user"));
                count.fetch_add(1, Ordering::SeqCst);
                Json(json!({"data":[]}))
            }
        }
    })).route("/edge/v1/magpie/quotas/history", get(|headers: HeaderMap, uri: Uri| async move {
        assert_eq!(key(&headers), Some(FIRST));
        assert_eq!(uri.query(), Some("days=7"));
        Json(json!({"data":[{"provider":"codex","user":"test…1234","lines":[{"name":"5 hours","points":[{"at":"2029-02-01T00:00:00Z","left":25},{"at":"2029-02-02T00:00:00Z","left":1e303}]}],"extra":FIRST}]}))
    }));
    let upstream = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    let h = shared();
    peer(&h, addr, FIRST);
    let s = TestServer::start(&h, environment()).await;
    let public_history = reply(
        s.request(Method::GET, "/v1/magpie/quotas/history?days=7"),
        200,
    )
    .await;
    assert_eq!(public_history["data"], json!([]));
    let live = reply(s.request(Method::GET, LIVE), 200).await;
    assert!(
        s.control
            .local_peer_quota_refresh("peer/codex", "unseen-user")
            .await
            .is_empty()
    );
    let updated = s
        .control
        .local_peer_quota_refresh("peer/codex", "synthetic user")
        .await;
    let history = s.control.local_peer_quota_history("7").await;
    s.end().await;
    upstream.abort();
    assert!(upstream.await.unwrap_err().is_cancelled());
    assert_eq!(
        refreshed.load(Ordering::SeqCst),
        1,
        "trusted refresh forwards only the selected card"
    );
    assert_eq!(updated[0]["windows"][0]["used"], 1.0);
    for row in [&live["data"][0], &updated[0]] {
        assert_eq!(row["provider"], "peer/codex");
        assert!(row.get("lastServedAt").is_none(), "{row}");
        assert!(row.get("last").is_none(), "{row}");
    }
    assert_eq!(
        history,
        vec![
            json!({"provider":"peer/codex","user":"","lines":[{"name":"5 hours","points":[{"at":"2029-02-01T00:00:00Z","left":25.0}]}]})
        ]
    );
}
