use super::*;
use axum::{
    Json, Router,
    http::{HeaderMap, StatusCode},
    routing::get,
};
use std::sync::atomic::{AtomicUsize, Ordering};

#[tokio::test]
async fn f1b_wallet_refresh_reads_sub2api_and_restarts_from_kept_card() {
    let h = shared();
    let peer = socket().await;
    let addr = peer.local_addr().unwrap();
    let mut p = ProviderSettings::new("wallet");
    p.endpoints.chat = Some(format!("http://{addr}/v1"));
    p.models.push("m".into());
    p.add_key("synthetic-wallet-key", None).unwrap();
    p.accounts.insert(
        "balanceURL".into(),
        serde_json::value::to_raw_value(&format!("http://{addr}/api/v1/user/profile")).unwrap(),
    );
    ProviderFile::open(&h.path("v2/providers.json"))
        .unwrap()
        .insert(p)
        .unwrap();
    let seen = Arc::new(AtomicUsize::new(0));
    let calls = seen.clone();
    let app = Router::new().route("/v1/usage", get(move |headers: HeaderMap| {
        let seen = calls.clone();
        async move {
            if headers.get("authorization").and_then(|v| v.to_str().ok()) != Some("Bearer synthetic-wallet-key") {
                return (StatusCode::UNAUTHORIZED, Json(json!({"error":"fixture"})));
            }
            seen.fetch_add(1, Ordering::SeqCst);
            (StatusCode::OK, Json(json!({"mode":"quota_limited","rate_limits":[{"window":"7d","used":1,"limit":8}]})))
        }
    }));
    let peer_task = tokio::spawn(async move { axum::serve(peer, app).await.unwrap() });
    let server = TestServer::start(&h, environment()).await;
    let before = reply(server.request(Method::GET, CARDS), 200).await;
    let refreshed = reply(
        server.request(Method::POST, "/v1/magpie/quotas/refresh?provider=wallet"),
        200,
    )
    .await;
    server.end().await;
    let server = TestServer::start(&h, environment()).await;
    let restarted = reply(server.request(Method::GET, CARDS), 200).await;
    server.end().await;
    peer_task.abort();
    assert!(peer_task.await.unwrap_err().is_cancelled());
    assert_eq!(before["data"], json!([]));
    assert_eq!(
        seen.load(Ordering::SeqCst),
        1,
        "refresh reads the same-origin sub2api key endpoint once"
    );
    for body in [refreshed, restarted] {
        assert_eq!(body["data"].as_array().unwrap().len(), 1, "{body}");
        assert_eq!(body["data"][0]["kind"], "balance");
        assert_eq!(body["data"][0]["windows"][0]["used"], 12.5);
        assert_eq!(body["data"][0]["pin"], "wallet/a1cea6d610");
    }
    let stored = fs::read_to_string(h.path("quotas.json")).unwrap();
    assert!(stored.contains("wallet/balance a1cea6d610f2113c"));
    assert!(!stored.contains("synthetic-wallet-key"));
}
