use super::*;
use axum::{
    Json, Router,
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use tokio::sync::{Notify, Semaphore};

#[tokio::test]
async fn f1b_key_allowance_cold_route_does_not_wait_and_ranks_by_real_windows() {
    let peer = socket().await;
    let addr = peer.local_addr().unwrap();
    let reading = Arc::new(Notify::new());
    let release = Arc::new(Semaphore::new(0));
    let calls = Arc::new(AtomicUsize::new(0));
    let (started, gate, seen) = (reading.clone(), release.clone(), calls.clone());
    let reset = SystemClock
        .now()
        .checked_add(Duration::from_secs(7200))
        .unwrap()
        .to_string();
    let app = Router::new().route("/v1/usage", get(move |headers: HeaderMap| {
        let (started, gate, seen, reset) = (started.clone(), gate.clone(), seen.clone(), reset.clone());
        async move {
            seen.fetch_add(1, Ordering::SeqCst);
            started.notify_one();
            gate.acquire().await.unwrap().forget();
            let used = if headers["authorization"] == "Bearer synthetic-route-allowance" { 8 } else { 1 };
            Json(json!({"mode":"quota_limited","rate_limits":[{"window":"5h","used":used,"limit":8,"reset_at":reset}]}))
        }
    })).route(CHAT, post(|headers: HeaderMap| async move {
        let first = headers["authorization"] == "Bearer synthetic-route-allowance";
        let reply = if first { "first" } else { "alternate" };
        Json(json!({"model":"m","choices":[{"index":0,"message":{"role":"assistant","content":reply},"finish_reason":"stop"}]}))
    }));
    let task = tokio::spawn(async move { axum::serve(peer, app).await.unwrap() });
    let h = shared();
    let mut p = ProviderSettings::new("wallet");
    p.endpoints.chat = Some(format!("http://{addr}/v1"));
    p.models.push("m".into());
    p.add_keys(
        &["synthetic-route-allowance", "synthetic-route-alternate"],
        None,
    )
    .unwrap();
    p.accounts.insert(
        "balanceURL".into(),
        serde_json::value::to_raw_value(&format!("http://{addr}/v1/usage")).unwrap(),
    );
    ProviderFile::open(&h.path("v2/providers.json"))
        .unwrap()
        .insert(p)
        .unwrap();
    let s = TestServer::start(&h, environment()).await;
    let request = || {
        s.request(Method::POST, CHAT)
            .json(&json!({"model":"wallet/m","messages":[{"role":"user","content":"hi"}]}))
    };
    let cold = tokio::time::timeout(Duration::from_secs(3), request().send())
        .await
        .unwrap()
        .unwrap()
        .status();
    tokio::time::timeout(Duration::from_secs(2), reading.notified())
        .await
        .expect("routing starts a background allowance read");
    release.add_permits(2);
    tokio::time::timeout(Duration::from_secs(4), async {
        loop {
            let cards = reply(s.request(Method::GET, CARDS), 200).await;
            if cards["data"].as_array().is_some_and(|rows| {
                rows.len() == 2 && rows.iter().any(|row| row["windows"][0]["used"] == 100.)
            }) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("route sample populates the kept window");
    let warm = reply(request(), 200).await;
    s.end().await;
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert_eq!(
        cold, 200,
        "cold routing finishes before vendor quota responds"
    );
    assert_eq!(
        warm["choices"][0]["message"]["content"], "alternate",
        "the key with a usable window ranks ahead of a full key"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn f1b_named_group_samples_only_the_permitted_key() {
    use super::wallet_modes::{FIRST, SECOND, provider};
    use moepie_core::{access::AccountRef, access::Accounts, routes::groups::GroupFile};

    let peer = socket().await;
    let h = shared();
    let p = provider(&h, "wallet", address(&peer), &[FIRST, SECOND]);
    let groups = GroupFile::open(&h.path("v2/groups.json")).unwrap();
    let group = json!({"groups":[{"id":"team","members":["wallet/m"]}]});
    groups
        .replace(
            &groups.snapshot().revision(),
            serde_json::from_value(group).unwrap(),
        )
        .unwrap();
    let (send, mut reads) = tokio::sync::mpsc::unbounded_channel();
    let app = Router::new()
        .route("/v1/usage", get(move |headers: HeaderMap| {
            let _ = send.send(headers["authorization"] == format!("Bearer {SECOND}"));
            async { Json(json!({"mode":"unrestricted","remaining":1})) }
        }))
        .route(CHAT, post(|headers: HeaderMap| async move {
            assert_eq!(headers["authorization"], format!("Bearer {SECOND}"));
            Json(json!({"model":"m","choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}]}))
        }));
    let task = tokio::spawn(async move { axum::serve(peer, app).await.unwrap() });
    let s = TestServer::start(&h, environment()).await;
    let keys = s.control.keys();
    let caller = keys.add("group caller", NewKey::Custom(KEY)).unwrap();
    let id = &p.keys[1].id;
    let accounts = Accounts::resolve(
        &[format!("wallet/{id}")],
        &[AccountRef {
            provider: "wallet",
            id,
            label: "Second",
        }],
    )
    .unwrap();
    for change in [
        Edit::Models(vec!["group/team".into()]),
        Edit::Accounts(accounts),
    ] {
        keys.edit(
            &caller.key.id,
            &keys.list().unwrap().revision,
            change,
            SystemClock.now(),
        )
        .unwrap();
    }
    let turn = |model: &str| {
        s.request(Method::POST, CHAT)
            .header(PAGE, "1")
            .bearer_auth(KEY)
            .json(&json!({"model":model,"messages":[{"role":"user","content":"hi"}]}))
    };
    expect(turn("wallet/m"), 403).await;
    expect(turn("group/team"), 200).await;
    let observed = timeout(Duration::from_secs(4), reads.recv()).await;
    s.end().await;
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert_eq!(observed.expect("missing group allowance read"), Some(true));
    assert!(
        reads.try_recv().is_err(),
        "unexpected second allowance read"
    );
}

#[tokio::test]
async fn f1b_single_key_remains_eligible_until_actual_refusal_and_recovers_on_read() {
    let peer = socket().await;
    let addr = peer.local_addr().unwrap();
    let refusing = Arc::new(AtomicBool::new(false));
    let sampled = Arc::new(AtomicUsize::new(0));
    let inference = Arc::new(AtomicUsize::new(0));
    let (state, reads, calls) = (refusing.clone(), sampled.clone(), inference.clone());
    let reset = SystemClock
        .now()
        .checked_add(Duration::from_secs(7200))
        .unwrap()
        .to_string();
    let app = Router::new().route("/v1/usage", get(move || {
        let used = if reads.fetch_add(1, Ordering::SeqCst) == 0 { 8 } else { 1 };
        let reset = reset.clone();
        async move { Json(json!({"mode":"quota_limited","rate_limits":[{"window":"5h","used":used,"limit":8,"reset_at":reset}]})) }
    })).route(CHAT, post(move || {
        calls.fetch_add(1, Ordering::SeqCst);
        let refuse = state.swap(false, Ordering::SeqCst);
        async move {
            if refuse { return (StatusCode::TOO_MANY_REQUESTS, Json(json!({"error":{"message":"api key 5小时限额已用完","type":"rate_limit_exceeded"}}))); }
            (StatusCode::OK, Json(json!({"model":"m","choices":[{"index":0,"message":{"role":"assistant","content":"serve"},"finish_reason":"stop"}]})))
        }
    }));
    let task = tokio::spawn(async move { axum::serve(peer, app).await.unwrap() });
    let h = shared();
    let mut p = ProviderSettings::new("wallet");
    p.endpoints.chat = Some(format!("http://{addr}/v1"));
    p.models.push("m".into());
    p.add_key("synthetic-single-route", None).unwrap();
    p.accounts.insert(
        "balanceURL".into(),
        serde_json::value::to_raw_value(&format!("http://{addr}/v1/usage")).unwrap(),
    );
    ProviderFile::open(&h.path("v2/providers.json"))
        .unwrap()
        .insert(p)
        .unwrap();
    let s = TestServer::start(&h, environment()).await;
    let request = || {
        s.request(Method::POST, CHAT)
            .json(&json!({"model":"wallet/m","messages":[{"role":"user","content":"hi"}]}))
    };
    let live = reply(s.request(Method::GET, "/v1/magpie/quotas"), 200).await;
    assert_eq!(live["data"][0]["windows"][0]["used"], 100.);
    reply(request(), 200).await;
    refusing.store(true, Ordering::SeqCst);
    let rest = request().send().await.unwrap().status();
    tokio::time::timeout(Duration::from_secs(4), async {
        loop {
            let kept = reply(s.request(Method::GET, CARDS), 200).await;
            if kept["data"][0]["windows"][0]["used"] == 12.5 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("actual quota refusal triggers a fresh allowance read despite TTL");
    reply(request(), 200).await;
    s.end().await;
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert_eq!(rest, 429);
    assert_eq!(sampled.load(Ordering::SeqCst), 2);
    assert_eq!(inference.load(Ordering::SeqCst), 3);
}
