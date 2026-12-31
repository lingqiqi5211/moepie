use super::{
    wallet_modes::{FIRST, OTHER, SECOND, caller, provider},
    *,
};
use axum::{Json, Router, http::HeaderMap, routing::get};
use moepie_unit_tests::ManualClock;
use std::sync::{
    Mutex,
    atomic::{AtomicUsize, Ordering},
};

const THIRD: &str = "fixture-wallet-shared-third";
const LIVE: &str = "/v1/magpie/quotas";
const REFRESH: &str = "/v1/magpie/quotas/refresh?provider=wallet&user=Primary";

#[tokio::test]
async fn f1b_shared_wallet_refresh_reads_only_group_members_then_splits_changed_balance() {
    let up = socket().await;
    let addr = up.local_addr().unwrap();
    let stage = Arc::new(AtomicUsize::new(0));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (scenario, visits) = (stage.clone(), seen.clone());
    let app = Router::new().route(
        "/v1/usage",
        get(move |headers: HeaderMap| {
            let state = scenario.load(Ordering::SeqCst);
            let calls = visits.clone();
            async move {
                let key = headers["authorization"]
                    .to_str()
                    .unwrap()
                    .strip_prefix("Bearer ")
                    .unwrap();
                let amount = match (state, key) {
                    (0, OTHER) => 8.,
                    (0, FIRST | SECOND | THIRD) => 10.,
                    (2, THIRD) => 5.,
                    (_, FIRST | SECOND | THIRD | OTHER) => 8.,
                    _ => panic!("unexpected fixture key"),
                };
                calls.lock().unwrap().push(key.to_owned());
                Json(json!({"mode":"unrestricted","remaining":amount}))
            }
        }),
    );
    let task = tokio::spawn(async move { axum::serve(up, app).await.unwrap() });
    let h = shared();
    let p = provider(&h, "wallet", addr, &[SECOND, FIRST, THIRD, OTHER]);
    let file = ProviderFile::open(&h.path("v2/providers.json")).unwrap();
    let revision = file.snapshot().get("wallet").unwrap().revision();
    file.update("wallet", &revision, |p| {
        for (k, label) in p
            .keys
            .iter_mut()
            .zip(["Primary", "Second", "Third", "Other"])
        {
            k.label = Some(label.into());
        }
        Ok(())
    })
    .unwrap();
    let clock = Arc::new(ManualClock::at(&SystemClock.now().to_string()));
    let runtime = Arc::new(Runtime::open(h.home(), clock.clone()).unwrap());
    let s = TestServer::start_runtime(runtime, environment()).await;
    caller(&s, &p);
    reply(s.request(Method::GET, LIVE), 200).await;
    clock.advance(Duration::from_secs(70).try_into().unwrap());
    stage.store(1, Ordering::SeqCst);
    let shared_rows = reply(s.request(Method::GET, LIVE), 200).await;
    assert_eq!(seen.lock().unwrap().len(), 8);
    seen.lock().unwrap().clear();
    stage.store(2, Ordering::SeqCst);
    let refreshed = reply(
        s.request(Method::POST, REFRESH)
            .header(PAGE, "1")
            .bearer_auth(KEY),
        200,
    )
    .await;
    assert_eq!(refreshed["data"].as_array().unwrap().len(), 1);
    assert_eq!(refreshed["data"][0]["user"], "Primary");
    assert_eq!(
        *seen.lock().unwrap(),
        vec![SECOND],
        "held refresh sees only the permitted group member"
    );
    seen.lock().unwrap().clear();
    clock.advance(Duration::from_secs(70).try_into().unwrap());
    s.end().await;
    // Binding a new listener gives the explicit refresh its own HTTP cooldown.
    let runtime = Arc::new(Runtime::open(h.home(), clock.clone()).unwrap());
    let s = TestServer::start_runtime(runtime, environment()).await;
    // Re-establish wide readings on the current listener from the saved history.
    stage.store(1, Ordering::SeqCst);
    reply(s.request(Method::GET, LIVE), 200).await;
    seen.lock().unwrap().clear();
    clock.advance(Duration::from_secs(70).try_into().unwrap());
    stage.store(2, Ordering::SeqCst);
    let after = reply(s.request(Method::POST, REFRESH), 200).await;
    s.end().await;
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    let mut hits = seen.lock().unwrap().clone();
    hits.sort();
    let mut expected = vec![FIRST, SECOND, THIRD];
    expected.sort();
    assert_eq!(
        hits, expected,
        "refreshing the leader asks each associated wallet and no others"
    );
    let group_for = |rows: &Value, name: &str| {
        rows["data"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["user"] == name)
            .unwrap()["sharedBalance"]
            .clone()
    };
    assert_eq!(
        group_for(&shared_rows, "Second"),
        "Primary",
        "the configured first wallet leads independent of the disk tag order"
    );
    assert_eq!(group_for(&shared_rows, "Third"), "Primary");
    assert!(group_for(&shared_rows, "Other").is_null());
    assert!(
        group_for(&after, "Third").is_null(),
        "a different balance breaks the association"
    );
    assert_eq!(group_for(&after, "Second"), "Primary");
}
