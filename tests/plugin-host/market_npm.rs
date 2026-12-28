use super::*;
use axum::{extract::Request, http::StatusCode};
use moepie_core::plugins::store::{Entry, Store, market::npm::Packages};
use moepie_unit_tests::ManualClock;
use serde_json::json;
use std::{
    fs,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};
use tokio::{sync::Semaphore, time::timeout};

#[tokio::test]
async fn stale_pages_keep_the_last_answer_and_update_checks_bypass_page_ttl() {
    let s = TestSandbox::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let counts = Arc::new(AtomicUsize::new(0));
    let (versions, weekly) = (calls.clone(), counts.clone());
    let app=Router::new().fallback(move |req:Request| {
        let (versions,weekly)=(versions.clone(),weekly.clone());
        async move {
            let path=req.uri().path();
            if path.starts_with("/counts/") {
                weekly.fetch_add(1,Ordering::Relaxed);
                return (StatusCode::OK,json!({"downloads":1234}).to_string());
            }
            if path!="/npm/demo/latest" {return (StatusCode::NOT_FOUND,String::new());}
            let i=versions.fetch_add(1,Ordering::Relaxed);
            if i>=3 {return (StatusCode::SERVICE_UNAVAILABLE,"fixture-private".to_owned());}
            (StatusCode::OK,json!({"version":format!("1.2.{i}"),"author":"Owner <never@invalid>","magpie":{"icon":"data:image/png;base64,TA=="}}).to_string())
        }
    });
    let (rt, server) = serve(&s, app).await;
    let store = Arc::new(Store::new(rt));
    let clock = Arc::new(ManualClock::at("2026-01-01T00:00:00Z"));
    let cache = Packages::with_clock(store.clone(), clock.clone());
    let got = cache.read(&["demo", "demo", "bad name"], false).await;
    assert_eq!(got.entries.len(), 1);
    let row = &got.entries["demo"];
    assert_eq!(
        (row.version.as_str(), row.publisher.as_str(), row.weekly),
        ("1.2.0", "Owner", 1234)
    );
    assert!(row.icon.starts_with("data:image/"));
    let disk = Packages::with_clock(store.clone(), clock.clone());
    assert_eq!(disk.cached(&["demo", "missing"]).await.entries.len(), 1);
    let dir = store.target("demo").unwrap();
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("package.json"), r#"{"version":"1.2.0"}"#).unwrap();
    store
        .change(|v| {
            v.plugins.push(Entry {
                spec: "demo".into(),
                ..Default::default()
            })
        })
        .unwrap();
    let updates = store
        .check_updates("2026-01-01T00:01:00Z".parse().unwrap(), true)
        .await
        .unwrap();
    assert_eq!(updates.waiting[0].latest, "1.2.1");
    clock.advance(jiff::SignedDuration::from_secs(599));
    assert_eq!(
        disk.read(&["demo"], true).await.entries["demo"].version,
        "1.2.0"
    );
    clock.advance(jiff::SignedDuration::from_secs(1));
    let stale = disk.read(&["demo"], false).await;
    assert!(stale.asking);
    assert_eq!(stale.entries["demo"].version, "1.2.0");
    assert_eq!(
        disk.read(&["demo"], true).await.entries["demo"].version,
        "1.2.2"
    );
    assert_eq!(counts.load(Ordering::Relaxed), 1);
    clock.advance(jiff::SignedDuration::from_secs(3000));
    assert_eq!(
        disk.read(&["demo"], true).await.entries["demo"].version,
        "1.2.2"
    );
    assert_eq!(counts.load(Ordering::Relaxed), 2);
    assert_eq!(calls.load(Ordering::Relaxed), 4);
    server.abort();
}

#[tokio::test]
async fn six_lanes_and_a_cancelled_waiter_still_publish_all_late_answers_once() {
    let s = TestSandbox::new();
    let ready = Arc::new(Semaphore::new(0));
    let gate = Arc::new(Semaphore::new(0));
    let (entered, hold) = (ready.clone(), gate.clone());
    let count = Arc::new(AtomicUsize::new(0));
    let calls = count.clone();
    let app = Router::new().fallback(move |req: Request| {
        let (entered, hold, calls) = (entered.clone(), hold.clone(), calls.clone());
        async move {
            if req.uri().path().starts_with("/counts/") {
                return "{}";
            }
            calls.fetch_add(1, Ordering::Relaxed);
            entered.add_permits(1);
            hold.acquire().await.unwrap().forget();
            r#"{"version":"1.2.3","magpie":{"icon":"javascript:alert(1)"}}"#
        }
    });
    let (rt, server) = serve(&s, app).await;
    let cache = Packages::new(Arc::new(Store::new(rt)));
    const NAMES: [&str; 9] = ["a", "b", "c", "d", "e", "f", "g", "h", "a"];
    let other = cache.clone();
    let first = tokio::spawn(async move { other.read(&NAMES, false).await });
    timeout(Duration::from_secs(3), ready.acquire_many(6))
        .await
        .unwrap()
        .unwrap()
        .forget();
    first.abort();
    assert_eq!(count.load(Ordering::Relaxed), 6);
    gate.add_permits(8);
    let got = cache.read(&NAMES, true).await;
    assert_eq!(got.entries.len(), 8);
    assert!(got.entries.values().all(|info| info.icon.is_empty()));
    assert_eq!(count.load(Ordering::Relaxed), 8);
    server.abort();
}

#[tokio::test]
async fn missing_requires_dist_confirmation_and_search_keeps_only_provider_plugins() {
    let s = TestSandbox::new();
    let app = Router::new().fallback(move |req: Request| async move {
        let body = match req.uri().path() {
            "/dist/index.json" => return (StatusCode::BAD_GATEWAY, String::new()),
            "/npm/-/v1/search" => json!({"objects":[
                {"package":{"name":"opencode-auth","keywords":["pi-package"]}},
                {"package":{"name":"chat-provider","keywords":["pi-package"]}},
                {"package":{"name":"chat-tools","keywords":["pi-package"]}},
                {"package":{"name":"opencode-runner"}}
            ]}),
            _ => return (StatusCode::NOT_FOUND, String::new()),
        };
        (StatusCode::OK, body.to_string())
    });
    let (rt, server) = serve(&s, app).await;
    let store = Arc::new(Store::new(rt));
    let clock = Arc::new(ManualClock::at("2026-01-01T00:00:00Z"));
    let cache = Packages::with_clock(store.clone(), clock.clone());
    let names = ["@magpie-community/no-answer", "absent"];
    let got = cache.read(&names, true).await;
    assert_eq!(got.entries.len(), 1);
    assert!(got.entries["absent"].version.is_empty());
    clock.advance(jiff::SignedDuration::from_secs(3600));
    assert!(cache.cached(&names).await.entries.is_empty());
    let hits = store.search_plugins("chat").await.unwrap();
    assert_eq!(
        hits.iter().map(|h| h.package.as_str()).collect::<Vec<_>>(),
        ["opencode-auth", "chat-provider"]
    );
    server.abort();
}
