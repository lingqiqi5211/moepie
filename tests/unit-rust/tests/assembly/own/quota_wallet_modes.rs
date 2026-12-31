use super::*;
use axum::{Json, Router, http::HeaderMap, routing::get};
use moepie_core::access::{AccountRef, Accounts};
use std::sync::atomic::{AtomicUsize, Ordering};

pub(super) const FIRST: &str = "q1aa-synthetic-wallet-1m2z";
pub(super) const SECOND: &str = "q2bb-synthetic-wallet-8n3x";
pub(super) const OTHER: &str = "q3cc-synthetic-wallet-9k4t";
const REFRESH: &str = "/v1/magpie/quotas/refresh";
const LIVE: &str = "/v1/magpie/quotas";

pub(super) fn provider(
    h: &TestSandbox,
    id: &str,
    addr: SocketAddr,
    keys: &[&str],
) -> ProviderSettings {
    let mut row = ProviderSettings::new(id);
    row.endpoints.chat = Some(format!("http://{addr}/v1"));
    row.models.push("m".into());
    row.add_keys(keys, None).unwrap();
    row.accounts.insert(
        "balanceURL".into(),
        serde_json::value::to_raw_value(&format!("http://{addr}/v1/usage")).unwrap(),
    );
    ProviderFile::open(&h.path("v2/providers.json"))
        .unwrap()
        .insert(row.clone())
        .unwrap();
    row
}

pub(super) fn caller(s: &TestServer, p: &ProviderSettings) {
    let keys = s.control.keys();
    let caller = keys
        .add("synthetic limited wallet", NewKey::Custom(KEY))
        .unwrap();
    let id = &p.keys[0].id;
    let accounts = Accounts::resolve(
        &[format!("{}/{id}", p.id)],
        &[AccountRef {
            provider: &p.id,
            id,
            label: "First test account",
        }],
    )
    .unwrap();
    for edit in [
        Edit::Quotas(true),
        Edit::Accounts(accounts),
        Edit::Models(vec!["wallet/m".into()]),
    ] {
        keys.edit(
            &caller.key.id,
            &keys.list().unwrap().revision,
            edit,
            SystemClock.now(),
        )
        .unwrap();
    }
}

#[tokio::test]
async fn f1b_wallet_modes_scope_before_network_and_strip_legacy_names() {
    let peer = socket().await;
    let addr = peer.local_addr().unwrap();
    let ok = Arc::new(AtomicUsize::new(0));
    let forbidden = Arc::new(AtomicUsize::new(0));
    let (good, bad) = (ok.clone(), forbidden.clone());
    let app = Router::new().route("/v1/usage", get(move |headers: HeaderMap| {
        let (good, bad) = (good.clone(), bad.clone());
        async move {
            let auth = headers.get("authorization").and_then(|value| value.to_str().ok());
            let counter = if auth.and_then(|s| s.strip_prefix("Bearer ")) == Some(FIRST) { &good } else { &bad };
            counter.fetch_add(1, Ordering::SeqCst);
            Json(json!({"mode":"quota_limited","remaining":1,"rate_limits":[{"window":"5h","limit":4,"used":1}]}))
        }
    }));
    let task = tokio::spawn(async move { axum::serve(peer, app).await.unwrap() });
    let mut results = Vec::new();
    for launch in ["live", "bulk", "pin"] {
        let h = shared();
        let p = provider(&h, "wallet", addr, &[FIRST, SECOND]);
        provider(&h, "unrelated", addr, &[OTHER]);
        let s = TestServer::start(&h, environment()).await;
        caller(&s, &p);
        let first = ok.load(Ordering::SeqCst);
        let fingerprint = p.keys[0].legacy_fingerprint();
        let pick = format!("{REFRESH}?provider=wallet&user={fingerprint}");
        let get = |path: &str| s.remote(path).bearer_auth(KEY);
        let post = |path: &str| {
            s.request(Method::POST, path)
                .header(PAGE, "1")
                .bearer_auth(KEY)
        };
        let before = reply(get(KEPT), 200).await;
        let got = match launch {
            "live" => reply(get("/v1/magpie/quotas"), 200).await,
            "bulk" => reply(post(REFRESH), 200).await,
            _ => reply(post(&pick), 200).await,
        };
        let kept = reply(get(KEPT), 200).await;
        let history = reply(get("/v1/magpie/quotas/history?provider=wallet"), 200).await;
        let after = ok.load(Ordering::SeqCst);
        s.end().await;
        results.push((
            launch,
            first,
            after,
            before,
            [got, kept, history],
            fingerprint,
        ));
    }
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert_eq!(
        forbidden.load(Ordering::SeqCst),
        0,
        "unauthorized account and model never reach vendor"
    );
    for (launch, before_count, after_count, before, bodies, fingerprint) in results {
        assert_eq!(before["data"], json!([]));
        assert_eq!(
            after_count - before_count,
            1,
            "{launch} issues exactly one upstream request"
        );
        for body in bodies {
            let data = body["data"].as_array().unwrap();
            assert_eq!(data.len(), 1, "{launch} {body}");
            assert_eq!(data[0]["pin"], format!("wallet/{fingerprint}"));
            for fragment in ["q1aa", "1m2z", "q2bb", "8n3x", "q3cc", "9k4t"] {
                assert!(!body.to_string().contains(fragment));
            }
        }
    }
}

#[tokio::test]
async fn f1b_refresh_grant_is_decided_before_cooldown_and_before_io() {
    let up = socket().await;
    let addr = up.local_addr().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let count = hits.clone();
    let app = Router::new().route(
        "/v1/usage",
        get(move |headers: HeaderMap| {
            count.fetch_add(1, Ordering::SeqCst);
            assert_eq!(headers["authorization"], format!("Bearer {FIRST}"));
            async { Json(json!({"mode":"quota_limited","remaining":7})) }
        }),
    );
    let task = tokio::spawn(async move { axum::serve(up, app).await.unwrap() });
    let mut checks = Vec::new();
    for (target, expected, reads) in [(None, 403, 0), (Some(1), 403, 0), (Some(0), 200, 1)] {
        let h = shared();
        let p = provider(&h, "wallet", addr, &[FIRST, SECOND]);
        let s = TestServer::start(&h, environment()).await;
        caller(&s, &p);
        let mut path = format!("{REFRESH}?provider=wallet");
        if let Some(index) = target {
            let key: &moepie_core::providers::ProviderKey = &p.keys[index];
            path.push_str(&format!("&user={}", key.legacy_fingerprint()));
        }
        let before = hits.load(Ordering::SeqCst);
        let mut statuses = Vec::new();
        for _ in 0..2 {
            let response = s
                .request(Method::POST, &path)
                .header(PAGE, "1")
                .bearer_auth(KEY)
                .send()
                .await
                .unwrap();
            statuses.push(response.status().as_u16());
        }
        s.end().await;
        checks.push((
            target,
            statuses,
            hits.load(Ordering::SeqCst) - before,
            expected,
            reads,
        ));
    }
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    for (target, statuses, hits, expected, reads) in &checks {
        assert_eq!(
            statuses, &[*expected; 2],
            "target={target:?}, all checks {checks:?}"
        );
        assert_eq!(
            hits, reads,
            "target={target:?}, denied calls must never reach the vendor"
        );
    }
}

#[tokio::test]
async fn f1b_named_wallet_checks_both_legacy_name_and_separate_credential_owners() {
    let up = socket().await;
    let addr = up.local_addr().unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let app = Router::new().route(
        "/private-balance",
        get(move |headers: HeaderMap| {
            let seen = seen.clone();
            async move {
                assert_eq!(headers["authorization"], "synthetic-separate-wallet-token");
                seen.fetch_add(1, Ordering::SeqCst);
                Json(json!({"balance":12}))
            }
        }),
    );
    let task = tokio::spawn(async move { axum::serve(up, app).await.unwrap() });
    for same_name in [true, false] {
        let h = shared();
        let p = provider(&h, "wallet", addr, &[FIRST, SECOND]);
        let file = ProviderFile::open(&h.path("v2/providers.json")).unwrap();
        let config = |value: &str| serde_json::value::to_raw_value(value).unwrap();
        let revision = file.snapshot().get("wallet").unwrap().revision();
        file.update("wallet", &revision, |p| {
            p.keys[0].label = Some("North".into());
            p.keys[1].label = Some(if same_name { "North" } else { "South" }.into());
            p.keys[1].enabled = !same_name;
            p.accounts.insert(
                "balanceURL".into(),
                config(&format!("http://{addr}/private-balance")),
            );
            p.accounts.insert("balancePath".into(), config("balance"));
            p.accounts.insert(
                "balanceToken".into(),
                config("synthetic-separate-wallet-token"),
            );
            Ok(())
        })
        .unwrap();
        let s = TestServer::start(&h, environment()).await;
        caller(&s, &p);
        let prior = calls.load(Ordering::SeqCst);
        let scoped = reply(s.remote(LIVE).bearer_auth(KEY), 200).await;
        assert_eq!(scoped["data"], json!([]));
        assert_eq!(
            calls.load(Ordering::SeqCst),
            prior,
            "shared name or shared credential owner blocks outbound, same_name={same_name}"
        );
        let local = reply(s.request(Method::GET, LIVE), 200).await;
        assert!(!local["data"].as_array().unwrap().is_empty());
        assert!(calls.load(Ordering::SeqCst) > prior);
        let kept = reply(s.remote(KEPT).bearer_auth(KEY), 200).await;
        assert_eq!(kept["data"], json!([]));
        s.end().await;
    }
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
}
