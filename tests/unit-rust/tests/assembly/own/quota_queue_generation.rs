use super::{wire_reader, *};
use axum::{
    Json, Router,
    http::StatusCode,
    routing::{get, post},
};
use std::sync::{
    RwLock,
    atomic::{AtomicUsize, Ordering},
};
use tokio::sync::Notify;

#[tokio::test]
async fn f1b_queued_generation_is_checked_before_invoking_the_quota_reader() {
    let upstream = socket().await;
    let vendor_addr = upstream.local_addr().unwrap();
    let first = Arc::new(Notify::new());
    let finish = Arc::new(Notify::new());
    let subsequent = Arc::new(Notify::new());
    let count = Arc::new(AtomicUsize::new(0));
    let (entered, release, called, visits) = (
        first.clone(),
        finish.clone(),
        subsequent.clone(),
        count.clone(),
    );
    let app = Router::new().route("/samples/{kind}/{id}", get(move || {
        let (entered, release, called) = (entered.clone(), release.clone(), called.clone());
        let turn = visits.fetch_add(1, Ordering::SeqCst);
        async move {
            if turn == 0 {
                entered.notify_one();
                release.notified().await;
            } else {
                called.notify_one();
            }
            Json(json!({"kind":"balance","windows":[],"balance":"$2"}))
        }
    })).route(CHAT, post(|| async {
        (StatusCode::TOO_MANY_REQUESTS, Json(json!({"error":{"message":"api key 5小时限额已用完","type":"rate_limit_exceeded"}})))
    }));
    let fixture = tokio::spawn(async move { axum::serve(upstream, app).await.unwrap() });
    let mut p = ProviderSettings::new("queued");
    p.endpoints.chat = Some(format!("http://{vendor_addr}/v1"));
    p.models.push("m".into());
    p.add_key("synthetic-generation-previous", None).unwrap();
    p.accounts.insert(
        "balanceURL".into(),
        serde_json::value::to_raw_value(&format!("http://{vendor_addr}/v1/usage")).unwrap(),
    );
    let current = Arc::new(RwLock::new(wire_reader::frame(p.clone(), 1)));
    let (gw, task) =
        wire_reader::gateway_link(Arc::new(SystemClock), current.clone(), vendor_addr).await;
    let http = client();
    let rest = http
        .post(format!("http://{gw}{CHAT}"))
        .json(&json!({"model":"queued/m","messages":[{"role":"user","content":"fixture"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(rest.status(), 429);
    timeout(Duration::from_secs(3), first.notified())
        .await
        .unwrap();
    let id = p.keys[0].id.clone();
    p.replace_key(&id, "synthetic-generation-replacement")
        .unwrap();
    *current.write().unwrap() = wire_reader::frame(p, 2);
    finish.notify_one();
    let stale = timeout(Duration::from_millis(600), subsequent.notified()).await;
    task.abort();
    fixture.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert!(fixture.await.unwrap_err().is_cancelled());
    assert!(
        stale.is_err(),
        "a queued old generation cannot invoke even a reader without a second check"
    );
    assert_eq!(count.load(Ordering::SeqCst), 1);
}
