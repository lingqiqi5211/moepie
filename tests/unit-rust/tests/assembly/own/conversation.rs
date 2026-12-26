use super::*;
use axum::{Json, Router, routing::post};
use std::sync::atomic::{AtomicUsize, Ordering};

#[tokio::test]
async fn ollama_shares_one_chat_reservation_and_guard() {
    let h = shared();
    let peer = socket().await;
    providers(&h, address(&peer));
    let count = Arc::new(AtomicUsize::new(0));
    let calls = count.clone();
    let app = Router::new().route("/visible/v1/chat/completions",post(move |Json(v): Json<Value>| async move {
        calls.fetch_add(1, Ordering::Relaxed);
        assert_eq!(v["model"], "m");
        assert_eq!(v["messages"][0]["content"], "hello");
        Json(json!({"id":"r","model":"m","choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":8,"completion_tokens":3,"total_tokens":11}}))
    }));
    let task = tokio::spawn(async move { axum::serve(peer, app).await.unwrap() });
    let s = TestServer::start(&h, environment()).await;
    let issued = reply(
        s.request(Method::POST, "/v1/magpie/keys")
            .json(&json!({"name":"bot","ttl":300,"models":["visible/*"],"tokens":50000})),
        201,
    )
    .await;
    let key = issued["key"].as_str().unwrap();
    let post = |name, prompt| {
        s.request(Method::POST, "/api/generate")
            .header(PAGE, "1")
            .bearer_auth(key)
            .header("user-agent", "editor/1")
            .json(&json!({"model":name,"prompt":prompt,"stream":false}))
    };
    let get = |p| s.remote(p).bearer_auth(key);
    let balance = "/v1/magpie/limit";
    assert_eq!(
        reply(post("visible/m", ""), 200).await["done_reason"],
        "load"
    );
    assert_eq!(reply(get(balance), 200).await["limit"]["calls"], 0);
    assert_eq!(count.load(Ordering::Relaxed), 0);
    let v = reply(post("visible/m", "hello"), 200).await;
    assert_eq!(v["response"], "ok");
    assert_eq!(v["eval_count"], 3);
    let limit = timeout(Duration::from_secs(5), async {
        for _ in 0..100 {
            let v = reply(get(balance), 200).await;
            if v["limit"]["calls"] != 0 {
                return v["limit"].clone();
            }
            tokio::task::yield_now().await;
        }
        panic!("missing settlement")
    })
    .await
    .unwrap();
    assert_eq!(limit["calls"], 1);
    assert_eq!(limit["tokens"], 11);
    assert!(limit.get("inFlight").is_none());
    let rows = reply(get("/v1/magpie/usage/requests"), 200).await;
    assert_eq!(rows["total"], 1);
    let item = &rows["rows"][0];
    assert_eq!(item["agent"], "editor");
    assert_eq!(item["callerKeyId"], issued["id"]);
    for model in ["secretprovider/m", "absent/m"] {
        assert_eq!(
            reply(post(model, "hello"), 404).await,
            json!({"error":"model not found"})
        );
    }
    assert_eq!(count.load(Ordering::Relaxed), 1);
    s.end().await;
    task.abort();
    let _ = task.await;
}
