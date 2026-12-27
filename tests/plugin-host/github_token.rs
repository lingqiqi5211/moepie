use super::*;
use axum::{extract::Request, http::StatusCode};
use moepie_core::plugins::store::{Entry, Store, market::Market};
use std::{
    fs,
    sync::{Arc, Mutex},
};

#[tokio::test]
async fn redirects_and_changed_origins_do_not_receive_or_reject_api_credentials() {
    let s = TestSandbox::new();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    let (other, sink) = serve(
        &s,
        Router::new().fallback(move |req: Request| {
            log.lock()
                .unwrap()
                .push(req.headers().contains_key("authorization"));
            async { StatusCode::UNAUTHORIZED }
        }),
    )
    .await;
    let target = format!("{}/other", other.sources.github_api);
    let prefix_log = seen.clone();
    let origin = Router::new().fallback(move |req: Request| {
        let location = target.clone();
        if req.uri().path().starts_with("/api/repos/") {
            assert!(req.headers().contains_key("authorization"));
        } else {
            prefix_log
                .lock()
                .unwrap()
                .push(req.headers().contains_key("authorization"));
        }
        async move { axum::response::Redirect::temporary(&location) }
    });
    let (mut rt, server) = serve(&s, origin).await;
    rt.set_github_token(Some("fixture-private"));
    let now = "2026-01-01T00:00:00Z".parse().unwrap();
    let err = rt.check_upgrade(now).await.unwrap_err();
    assert!(err.to_string().contains("redirect"));
    assert!(seen.lock().unwrap().is_empty());
    let base = rt.sources.github_api.clone();
    for prefix in ["-other", "/alt"] {
        rt.sources.github_api = format!("{base}{prefix}");
        assert!(rt.check_upgrade(now).await.is_err());
    }
    rt.sources.github_api = other.sources.github_api;
    assert!(rt.check_upgrade(now).await.is_err());
    assert_eq!(*seen.lock().unwrap(), [false, false, false]);
    assert!(rt.github_refused().is_none());
    server.abort();
    sink.abort();
}

#[tokio::test]
async fn only_an_authenticated_401_retries_once_and_only_the_last_32_refusals_are_kept() {
    let s = TestSandbox::new();
    let log = Arc::new(Mutex::new(Vec::new()));
    let seen = log.clone();
    let app = Router::new().fallback(move |req: Request| {
        let auth = req.headers().get("authorization");
        seen.lock().unwrap().push(auth.is_some());
        let forbidden = auth.is_some_and(|a| a == "Bearer denied");
        async move {
            if forbidden {
                StatusCode::FORBIDDEN
            } else {
                StatusCode::UNAUTHORIZED
            }
        }
    });
    let (mut rt, server) = serve(&s, app).await;
    let now = "2026-01-01T00:00:00Z".parse().unwrap();
    rt.set_github_token(Some("denied"));
    assert!(rt.check_upgrade(now).await.is_err());
    assert!(rt.github_refused().is_none());
    assert_eq!(*log.lock().unwrap(), [true]);
    for n in 0..33 {
        rt.set_github_token(Some(&format!("fixture-{n}")));
        assert!(rt.check_upgrade(now).await.is_err());
        assert!(rt.github_refused().is_some());
    }
    assert_eq!(&log.lock().unwrap()[1..], [true, false].repeat(33));
    rt.set_github_token(Some("fixture-0"));
    assert!(rt.github_refused().is_none());
    rt.set_github_token(Some("fixture-1"));
    assert!(rt.github_refused().is_some());
    server.abort();
}

#[tokio::test]
async fn git_and_bun_share_refusals_but_the_market_never_gets_authorization() {
    let s = TestSandbox::new();
    let trace = Arc::new(Mutex::new(vec![]));
    let calls = trace.clone();
    let app = Router::new().fallback(move |req: Request| {
        let calls = calls.clone();
        async move {
            let auth = req.headers().get("authorization").and_then(|v| v.to_str().ok()).unwrap_or_default();
            let path = req.uri().path();
            calls.lock().unwrap().push((path.to_string(), auth.to_string()));
            let body = match path {
                "/list" => r#"{"plugins":[{"package":"fixture","community":true}]}"#,
                _ if auth.ends_with("stale") => return (StatusCode::UNAUTHORIZED,"fixture-private"),
                "/api/repos/oven-sh/bun/releases/latest" => r#"{"tag_name":"bun-v1.0.0","published_at":"2020-01-01T00:00:00Z","draft":false,"prerelease":false}"#,
                "/api/repos/owner/demo/commits" => r#"[{"sha":"abcdef123456"}]"#,
                _ => return (StatusCode::NOT_FOUND,""),
            };
            (StatusCode::OK, body)
        }
    });
    let (mut rt, server) = serve(&s, app).await;
    rt.env
        .vars
        .push(("GITHUB_TOKEN".into(), "env-stale".into()));
    rt.env.vars.push(("GH_TOKEN".into(), "secondary".into()));
    rt.set_github_token(Some("settings-stale"));
    let now = "2026-01-01T00:00:00Z".parse().unwrap();
    assert!(rt.check_upgrade(now).await.unwrap().is_none());
    assert!(rt.github_refused().is_some());
    let mut store = Store::new(rt.clone());
    let dir = s.path("data/plugins");
    fs::create_dir_all(dir.join("node_modules/demo")).unwrap();
    fs::write(
        dir.join("package.json"),
        r#"{"dependencies":{"demo":"github:owner/demo"}}"#,
    )
    .unwrap();
    fs::write(dir.join("node_modules/demo/.bun-tag"), "1234567").unwrap();
    store
        .change(|list| {
            list.plugins.push(Entry {
                spec: "github:owner/demo".into(),
                ..Default::default()
            })
        })
        .unwrap();
    let updates = store.check_updates(now, true).await.unwrap();
    assert_eq!(updates.waiting[0].latest, "abcdef123456");
    store.runtime.set_github_token(Some("changed"));
    assert!(store.runtime.github_refused().is_none());
    assert_eq!(
        store.check_updates(now, true).await.unwrap().waiting.len(),
        1
    );
    assert!(
        Market::new(store.runtime.clone())
            .read(false)
            .await
            .complete
    );
    rt.set_github_token(None);
    for _ in 0..2 {
        assert!(rt.check_upgrade(now).await.unwrap().is_none());
    }
    let log = trace.lock().unwrap();
    assert_eq!(log[2].0, "/api/repos/owner/demo/commits");
    assert_eq!(log[4].0, "/list");
    assert_eq!(
        log.iter().map(|v| v.1.as_str()).collect::<Vec<_>>(),
        [
            "Bearer settings-stale",
            "",
            "",
            "Bearer changed",
            "",
            "Bearer env-stale",
            "",
            "Bearer secondary"
        ]
    );
    server.abort();
}
