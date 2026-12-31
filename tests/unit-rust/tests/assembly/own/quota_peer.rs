use super::*;

#[path = "quota_peer_local.rs"]
mod local;
use axum::{
    Json, Router,
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::get,
};
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::Notify;

const LIVE: &str = "/v1/magpie/quotas";
const FIRST: &str = "peer-one-fixture-WAAA";
const SECOND: &str = "peer-two-fixture-WBBB";

fn peer(h: &TestSandbox, addr: SocketAddr, key: &str) {
    let mut row = ProviderSettings::new("peer");
    row.preset = Some("remote-magpie".into());
    row.endpoints.chat = Some(format!("http://{addr}/edge/v1"));
    row.models.push("m".into());
    row.add_keys(&[key], None).unwrap();
    let file = ProviderFile::open(&h.path("v2/providers.json")).unwrap();
    if let Some(old) = file.snapshot().get("peer") {
        let id = old.keys[0].id.clone();
        file.update("peer", &old.revision(), |p| p.replace_key(&id, key))
            .unwrap();
    } else {
        file.insert(row).unwrap();
    }
}

fn key(headers: &HeaderMap) -> Option<&str> {
    headers.get("x-api-key").and_then(|v| v.to_str().ok())
}

#[tokio::test]
async fn f1b_peer_cards_are_cached_local_only_and_limits_use_their_own_key() {
    peer_cards(false).await;
}

#[tokio::test]
async fn f1c_asked_peer_get_only_reads_cards_and_limits_already_held_by_the_peer() {
    peer_cards(true).await;
}

async fn peer_cards(asked: bool) {
    let socket = socket().await;
    let addr = socket.local_addr().unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let counts = (calls.clone(), calls.clone());
    let app = Router::new().route("/edge/v1/magpie/quotas/cards", get(move |headers: HeaderMap| {
        let calls = counts.0.clone();
        async move {
            calls.fetch_add(1, Ordering::SeqCst);
            assert_eq!(key(&headers), Some(FIRST));
            Json(json!({"data":[
                {"provider":"codex","name":"Codex","windows":[],"user":FIRST},
                {"provider":"inherited/codex","name":"Other","from":"elsewhere","windows":[]}
            ]}))
        }
    })).route("/edge/v1/magpie/limit", get(move |headers: HeaderMap| {
        let calls = counts.1.clone();
        async move {
            calls.fetch_add(1, Ordering::SeqCst);
            assert_eq!(key(&headers), Some(FIRST));
            Json(json!({"limited":true,"limit":{"period":"day","calls":2,"tokenLimit":10,"tokens":3,"tokensLeft":7},
                "limits":[{"period":"day","tokenLimit":10,"tokens":3},{"period":"week","costLimit":25,"cost":2.45}]}))
        }
    }));
    let task = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    let h = shared();
    if asked {
        fs::write(h.path("settings.json"), r#"{"quotaReads":"asked"}"#).unwrap();
    }
    peer(&h, addr, FIRST);
    let s = TestServer::start(&h, environment()).await;
    let keys = s.control.keys();
    let caller = keys
        .add("synthetic held peer", NewKey::Custom(KEY))
        .unwrap();
    for edit in [Edit::Quotas(true), Edit::Models(vec!["peer/m".into()])] {
        keys.edit(
            &caller.key.id,
            &keys.list().unwrap().revision,
            edit,
            SystemClock.now(),
        )
        .unwrap();
    }
    let held = reply(s.remote(LIVE).bearer_auth(KEY), 200).await;
    let get = |path: &str| s.request(Method::GET, path);
    let kept = reply(get(KEPT), 200).await;
    let cards = reply(get(CARDS), 200).await;
    let history = reply(get("/v1/magpie/quotas/history"), 200).await;
    reply(
        s.request(
            Method::POST,
            "/v1/magpie/quotas/refresh?provider=peer%2Fcodex",
        ),
        400,
    )
    .await;
    let cold_calls = calls.load(Ordering::SeqCst);
    let rows = reply(get(LIVE), 200).await;
    let cached = reply(get(LIVE), 200).await;
    s.end().await;
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "only unrestricted live asks peer"
    );
    assert_eq!(
        cold_calls, 0,
        "held and cache-only paths make zero upstream calls"
    );
    assert_eq!(rows, cached);
    for value in [kept, cards, history, held] {
        assert_eq!(value["data"], json!([]));
    }
    assert_eq!(
        rows["data"].as_array().unwrap().len(),
        2,
        "read local peer and key limit once"
    );
    assert_eq!(rows["data"][0]["provider"], "peer/codex");
    assert!(rows["data"][0]["user"].as_str().unwrap_or("").is_empty());
    assert_eq!(rows["data"][1]["provider"], "peer/~keys");
    assert_eq!(rows["data"][1]["gatewayKey"]["tokensLeft"], 7);
    assert_eq!(rows["data"][1]["windows"][1]["name"], "Spend this week");
    assert!(!rows.to_string().contains(FIRST));
}

#[tokio::test]
async fn f1b_peer_key_replacement_blocks_late_cards_and_a_held_peer_shows_only_limits() {
    peer_replacement(true).await;
    peer_replacement(false).await;
}

async fn peer_replacement(replace_cache_first: bool) {
    let socket = socket().await;
    let addr = socket.local_addr().unwrap();
    let hit = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let (incoming, unblock) = (hit.clone(), release.clone());
    let app = Router::new()
        .route(
            "/edge/v1/magpie/quotas/cards",
            get(move |headers: HeaderMap| {
                let (incoming, unblock) = (incoming.clone(), unblock.clone());
                async move {
                    if key(&headers) == Some(FIRST) {
                        incoming.notify_one();
                        unblock.notified().await;
                        return Json(
                            json!({"data":[{"provider":"old","name":"old","windows":[]}]}),
                        )
                        .into_response();
                    }
                    assert_eq!(key(&headers), Some(SECOND));
                    (
                        StatusCode::FORBIDDEN,
                        Json(json!({"error":{"code":"gateway_key_held"}})),
                    )
                        .into_response()
                }
            }),
        )
        .route(
            "/edge/v1/magpie/limit",
            get(move |headers: HeaderMap| async move {
                assert!(matches!(key(&headers), Some(FIRST | SECOND)));
                Json(json!({"limited":false}))
            }),
        );
    let task = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    let h = shared();
    peer(&h, addr, FIRST);
    let s = TestServer::start(&h, environment()).await;
    let old = tokio::spawn(reply(s.request(Method::GET, LIVE), 200));
    tokio::time::timeout(Duration::from_secs(4), hit.notified())
        .await
        .unwrap();
    peer(&h, addr, SECOND);
    s.runtime.reload().unwrap();
    let replacement = if replace_cache_first {
        Some(reply(s.request(Method::GET, LIVE), 200).await)
    } else {
        None
    };
    release.notify_one();
    let outdated = old.await.unwrap();
    let replacement = match replacement {
        Some(value) => value,
        None => reply(s.request(Method::GET, LIVE), 200).await,
    };
    let cached = reply(s.request(Method::GET, LIVE), 200).await;
    s.end().await;
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert_eq!(
        replacement["data"].as_array().unwrap().len(),
        1,
        "held peer cards are removed"
    );
    assert_eq!(replacement["data"][0]["provider"], "peer/~keys");
    assert_eq!(replacement["data"][0]["gatewayKey"]["limited"], false);
    assert_eq!(replacement, cached);
    assert!(
        !outdated.to_string().contains("peer/old"),
        "discard an in-flight read for the revoked key even before seeing a replacement cache entry, replaced={replace_cache_first}"
    );
}
