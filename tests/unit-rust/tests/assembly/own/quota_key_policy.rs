use super::*;
use axum::{
    Json, Router,
    http::StatusCode,
    routing::{get, post},
};
use moepie_unit_tests::ManualClock;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use tokio::sync::Notify;

fn provider(h: &TestSandbox, addr: SocketAddr) {
    let mut p = ProviderSettings::new("policy");
    p.endpoints.chat = Some(format!("http://{addr}/v1"));
    p.models.push("m".into());
    p.add_key("synthetic-policy-key", None).unwrap();
    p.accounts.insert(
        "balanceURL".into(),
        serde_json::value::to_raw_value(&format!("http://{addr}/v1/usage")).unwrap(),
    );
    ProviderFile::open(&h.path("v2/providers.json"))
        .unwrap()
        .insert(p)
        .unwrap();
}

fn chat(s: &TestServer) -> RequestBuilder {
    s.request(Method::POST, CHAT)
        .json(&json!({"model":"policy/m","messages":[{"role":"user","content":"hi"}]}))
}

fn inference(refuse: bool) -> (StatusCode, Json<Value>) {
    if refuse {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            Json(
                json!({"error":{"message":"api key 5小时限额已用完","type":"rate_limit_exceeded"}}),
            ),
        );
    }
    (
        StatusCode::OK,
        Json(
            json!({"model":"m","choices":[{"index":0,"message":{"role":"assistant","content":"fixture"},"finish_reason":"stop"}]}),
        ),
    )
}

async fn pending(flag: &Notify) {
    tokio::time::timeout(Duration::from_secs(4), flag.notified())
        .await
        .unwrap();
}

#[tokio::test]
async fn f1b_key_allowance_asked_only_reads_for_explicit_refresh_or_actual_refusal() {
    let up = socket().await;
    let addr = up.local_addr().unwrap();
    let requests = Arc::new(AtomicUsize::new(0));
    let refused = Arc::new(AtomicBool::new(false));
    let (seen, refuse) = (requests.clone(), refused.clone());
    let app = Router::new()
        .route(
            "/v1/usage",
            get(move || {
                let n = seen.fetch_add(1, Ordering::SeqCst);
                async move { Json(json!({"mode":"unrestricted","remaining":n})) }
            }),
        )
        .route(
            CHAT,
            post(move || {
                let yes = refuse.swap(false, Ordering::SeqCst);
                async move { inference(yes) }
            }),
        );
    let task = tokio::spawn(async move { axum::serve(up, app).await.unwrap() });
    let h = shared();
    provider(&h, addr);
    let path = h.path("settings.json");
    let mut settings: Value =
        serde_json::from_slice(&fs::read(&path).unwrap_or_else(|_| b"{}".to_vec())).unwrap();
    settings["quotaReads"] = "asked".into();
    fs::write(path, settings.to_string()).unwrap();
    let s = TestServer::start(&h, environment()).await;
    reply(chat(&s), 200).await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    let ordinary = requests.load(Ordering::SeqCst);
    for path in ["/v1/magpie/quotas?kept=1", CARDS, "/v1/magpie/quotas"] {
        reply(s.request(Method::GET, path), 200).await;
    }
    let after_get = requests.load(Ordering::SeqCst);
    let manual = reply(
        s.request(Method::POST, "/v1/magpie/quotas/refresh?provider=policy"),
        200,
    )
    .await;
    refused.store(true, Ordering::SeqCst);
    assert_eq!(chat(&s).send().await.unwrap().status(), 429);
    tokio::time::timeout(Duration::from_secs(4), async {
        while requests.load(Ordering::SeqCst) < 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    s.end().await;
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert_eq!(
        ordinary, 0,
        "asked mode does not start a routing background request"
    );
    assert_eq!(after_get, 0, "GET quota routes do not ask the key vendor");
    assert_eq!(manual["data"][0]["balance"], "$0.00");
    assert_eq!(requests.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn f1b_key_allowance_refusal_queues_one_read_and_discards_the_inflight_sample() {
    queued_read(false).await;
    queued_read(true).await;
}

async fn queued_read(disable: bool) {
    let up = socket().await;
    let addr = up.local_addr().unwrap();
    let seen = Arc::new(AtomicUsize::new(0));
    let first = Arc::new(Notify::new());
    let second = Arc::new(Notify::new());
    let release_first = Arc::new(Notify::new());
    let release_second = Arc::new(Notify::new());
    let (count, cold, next, old, fresh) = (
        seen.clone(),
        first.clone(),
        second.clone(),
        release_first.clone(),
        release_second.clone(),
    );
    let app = Router::new()
        .route(
            "/v1/usage",
            get(move || {
                let n = count.fetch_add(1, Ordering::SeqCst);
                let (started, gate) = if n == 0 {
                    (cold.clone(), old.clone())
                } else {
                    (next.clone(), fresh.clone())
                };
                async move {
                    started.notify_one();
                    gate.notified().await;
                    Json(json!({"mode":"unrestricted","remaining":n}))
                }
            }),
        )
        .route(CHAT, post(|| async { inference(true) }));
    let task = tokio::spawn(async move { axum::serve(up, app).await.unwrap() });
    let h = shared();
    provider(&h, addr);
    let s = TestServer::start(&h, environment()).await;
    assert_eq!(chat(&s).send().await.unwrap().status(), 429);
    pending(&first).await;
    assert_eq!(seen.load(Ordering::SeqCst), 1);
    if disable {
        let file = ProviderFile::open(&h.path("v2/providers.json")).unwrap();
        file.update(
            "policy",
            &file.snapshot().get("policy").unwrap().revision(),
            |p| {
                p.enabled = false;
                Ok(())
            },
        )
        .unwrap();
        let runtime = s.runtime.clone();
        assert!(
            tokio::task::spawn_blocking(move || runtime.reload())
                .await
                .unwrap()
                .unwrap()
        );
    }
    release_first.notify_one();
    if disable {
        assert!(
            tokio::time::timeout(Duration::from_millis(500), second.notified())
                .await
                .is_err(),
            "revoked generation cannot perform the queued read"
        );
        assert_eq!(
            reply(s.request(Method::GET, CARDS), 200).await["data"],
            json!([])
        );
        s.end().await;
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        return;
    }
    pending(&second).await;
    let interim = reply(s.request(Method::GET, CARDS), 200).await;
    assert_eq!(
        interim["data"],
        json!([]),
        "older in-flight sample was superseded at refusal"
    );
    release_second.notify_one();
    tokio::time::timeout(Duration::from_secs(4), async {
        loop {
            let cards = reply(s.request(Method::GET, CARDS), 200).await;
            if cards["data"][0]["balance"] == "$1.00" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    s.end().await;
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert_eq!(seen.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn f1b_key_allowance_empty_success_gets_thirty_minutes_and_failures_still_retry_in_one() {
    for succeeds in [true, false] {
        let up = socket().await;
        let addr = up.local_addr().unwrap();
        let seen = Arc::new(AtomicUsize::new(0));
        let called = Arc::new(Notify::new());
        let (count, hit) = (seen.clone(), called.clone());
        let app = Router::new()
            .route(
                "/v1/usage",
                get(move || {
                    count.fetch_add(1, Ordering::SeqCst);
                    hit.notify_one();
                    async move {
                        if succeeds {
                            (
                                StatusCode::OK,
                                Json(json!({"mode":"unrestricted","remaining":2})),
                            )
                        } else {
                            (StatusCode::SERVICE_UNAVAILABLE, Json(json!({})))
                        }
                    }
                }),
            )
            .route(CHAT, post(|| async { inference(false) }));
        let task = tokio::spawn(async move { axum::serve(up, app).await.unwrap() });
        let h = shared();
        provider(&h, addr);
        let clock = Arc::new(ManualClock::at(&SystemClock.now().to_string()));
        let runtime = Arc::new(Runtime::open(h.home(), clock.clone()).unwrap());
        let s = TestServer::start_runtime(runtime, environment()).await;
        reply(chat(&s), 200).await;
        pending(&called).await;
        tokio::time::sleep(Duration::from_millis(180)).await;
        clock.advance(Duration::from_secs(70).try_into().unwrap());
        reply(chat(&s), 200).await;
        tokio::time::sleep(Duration::from_millis(180)).await;
        assert_eq!(
            seen.load(Ordering::SeqCst),
            if succeeds { 1 } else { 2 },
            "empty success and failure have different TTLs"
        );
        if succeeds {
            clock.advance(Duration::from_secs(1740).try_into().unwrap());
            reply(chat(&s), 200).await;
            pending(&called).await;
            assert_eq!(seen.load(Ordering::SeqCst), 2);
        }
        s.end().await;
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
    }
}
