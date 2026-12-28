use super::*;
use axum::{extract::Request, http::StatusCode};
use moepie_core::plugins::store::{Entry, Store};
use serde_json::json;
use std::{
    fs,
    path::Path,
    sync::{Arc, Mutex},
};

#[tokio::test]
async fn installed_packages_follow_the_current_settings_and_keep_each_sources_auth_private() {
    let s = TestSandbox::new();
    let calls = Arc::new(Mutex::new(vec![]));
    let seen = calls.clone();
    let app = Router::new().fallback(move |req: Request| {
        let log = seen.clone();
        async move {
            let path = req.uri().path();
            let header = req.headers().get("authorization").and_then(|v| v.to_str().ok());
            log.lock().unwrap().push((path.to_owned(), header.unwrap_or("").to_owned()));
            match path {
                "/api/repos/oven-sh/bun/releases/latest" if header == Some("Bearer saved-a") => (StatusCode::UNAUTHORIZED, ""),
                "/api/repos/oven-sh/bun/releases/latest" => (StatusCode::OK, r#"{"tag_name":"bun-v1.0.0","published_at":"2025-01-01T00:00:00Z","draft":false,"prerelease":false}"#),
                "/private/demo/latest" | "/npm-mirror/demo/latest" | "/npm/demo/latest" => (StatusCode::OK, r#"{"version":"1.1.0"}"#),
                _ => (StatusCode::NOT_FOUND, ""),
            }
        }
    });
    let (mut rt, task) = serve(&s, app).await;
    rt.env
        .vars
        .push(("GITHUB_TOKEN".into(), "fixture-env".into()));
    let private = rt.sources.npm.replace("/npm", "/private");
    let store = Store::new(rt.clone());
    let dir = store.target("demo").unwrap();
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("package.json"), r#"{"version":"1.0.0"}"#).unwrap();
    fs::write(
        s.path("data/plugins/.npmrc"),
        format!(
            "{}/:_authToken=npm-only\n{}/:_authToken=${{GITHUB_TOKEN}}\n",
            &private[5..],
            &rt.sources.npm[5..]
        ),
    )
    .unwrap();
    store
        .change(|list| {
            list.plugins.push(Entry {
                spec: "demo".into(),
                ..Default::default()
            })
        })
        .unwrap();
    let path = s.path("data/settings.json");
    let now = "2026-01-01T00:00:00Z".parse().unwrap();
    let run = async || {
        assert_eq!(
            store.check_updates(now, true).await.unwrap().waiting[0].latest,
            "1.1.0"
        );
        assert!(rt.check_upgrade(now).await.unwrap().is_none());
    };
    fs::write(
        &path,
        json!({"npmRegistry":private, "chinaMirror":true, "githubToken":" saved-a "}).to_string(),
    )
    .unwrap();
    run().await;
    assert!(rt.github_refused().is_some());
    fs::write(&path, r#"{"chinaMirror":true,"githubToken":"saved-b"}"#).unwrap();
    assert!(rt.github_refused().is_none());
    run().await;
    fs::remove_file(path).unwrap();
    run().await;
    let api = "/api/repos/oven-sh/bun/releases/latest";
    assert_eq!(
        *calls.lock().unwrap(),
        [
            ("/private/demo/latest", "Bearer npm-only"),
            (api, "Bearer saved-a"),
            (api, ""),
            ("/npm-mirror/demo/latest", ""),
            ("/npm/demo/latest", ""),
            (api, "Bearer saved-b"),
            ("/npm/demo/latest", ""),
            (api, "Bearer fixture-env"),
        ]
        .map(|(path, auth)| (path.to_owned(), auth.to_owned()))
    );
    task.abort();
    let _ = task.await;
}

#[tokio::test]
async fn invalid_settings_block_downloads_until_recovery_and_deletion_does_not_revive_a_backup() {
    let s = TestSandbox::new();
    let (rt, task) = serve(
        &s,
        Router::new().fallback(|| async { StatusCode::IM_A_TEAPOT }),
    )
    .await;
    let store = Store::new(rt);
    fs::create_dir_all(s.path("data/plugins")).unwrap();
    let path = s.path("data/settings.json");
    let backup = s.path("data/settings.json.bak");
    let custom = format!("{}/saved", store.runtime.sources.npm);
    fs::write(&path, "{").unwrap();
    assert!(store.registry_for("demo").is_err());
    fs::write(
        &backup,
        format!("\u{feff}{}", json!({"NPMREGISTRY":custom})),
    )
    .unwrap();
    assert_eq!(store.registry_for("demo").unwrap().base, custom);
    fs::write(&path, r#"{"port":"invalid","chinaMirror":true}"#).unwrap();
    assert_eq!(store.registry_for("demo").unwrap().base, custom);
    fs::remove_file(&path).unwrap();
    assert_eq!(
        store.registry_for("demo").unwrap().base,
        store.runtime.sources.npm
    );
    fs::remove_file(backup).unwrap();
    for invalid in [
        r#"{"npmRegistry":42}"#,
        r#"{"chinaMirror":1}"#,
        r#"{"githubToken":{}}"#,
        r#"{"npmRegistry":"https://user@invalid.test/"}"#,
    ] {
        fs::write(&path, invalid).unwrap();
        assert!(store.registry_for("demo").is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), invalid);
    }
    task.abort();
    let _ = task.await;
}

#[tokio::test]
async fn explicit_market_refresh_uses_the_current_mirror_setting() {
    use moepie_core::plugins::store::market::Market;
    let s = TestSandbox::new();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    let app = Router::new().fallback(move |req: Request| {
        let log = log.clone();
        async move {
            let path = req.uri().path();
            log.lock()
                .unwrap()
                .push((path.to_owned(), req.headers().contains_key("authorization")));
            if path == "/mirror" {
                (
                    StatusCode::OK,
                    r#"{"plugins":[{"package":"demo","community":true}]}"#,
                )
            } else {
                (StatusCode::SERVICE_UNAVAILABLE, "")
            }
        }
    });
    let (rt, task) = serve(&s, app).await;
    let path = rt.env.root.join("settings.json");
    fs::create_dir_all(&rt.env.root).unwrap();
    let market = Market::new(rt);
    assert!(!market.read(false).await.complete);
    fs::write(
        &path,
        r#"{"chinaMirror":true,"githubToken":"fixture-only"}"#,
    )
    .unwrap();
    let result = market.read(true).await;
    assert!(result.complete);
    assert_eq!(result.plugins[0].package, "demo");
    fs::remove_file(path).unwrap();
    let stale = market.read(true).await;
    assert!(!stale.complete);
    assert_eq!(stale.plugins[0].package, "demo");
    task.abort();
    let _ = task.await;
    let seen = seen.lock().unwrap();
    assert_eq!(seen.iter().filter(|(path, _)| path == "/mirror").count(), 1);
    assert!(seen.iter().all(|(_, signed)| !signed));
}

#[tokio::test]
async fn registry_environment_uses_bun_order_and_skips_invalid_values() {
    let s = TestSandbox::new();
    let (rt, task) = serve(&s, Router::new()).await;
    let mut store = Store::new(rt);
    let urls = |part| format!("{}/{part}", store.runtime.sources.npm);
    let (lower, upper, bun) = (urls("lower"), urls("upper"), urls("bun"));
    let select = |store: &Store| store.registry_for("demo").unwrap().base;
    let add = |store: &mut Store, key: &str, url: &str| {
        store.runtime.env.vars.push((key.into(), url.into()));
    };
    add(&mut store, "NPM_CONFIG_REGISTRY", &upper);
    add(&mut store, "npm_config_registry", &lower);
    assert_eq!(select(&store), upper);
    add(&mut store, "BUN_CONFIG_REGISTRY", &bun);
    assert_eq!(select(&store), bun);
    add(&mut store, "BUN_CONFIG_REGISTRY", "file:///invalid");
    add(&mut store, "NPM_CONFIG_REGISTRY", "ftp://invalid.test");
    assert_eq!(select(&store), lower);
    task.abort();
    let _ = task.await;
}

#[tokio::test]
async fn installer_settings_never_become_ordinary_child_variables() {
    let s = TestSandbox::new();
    let (mut rt, task) = serve(&s, Router::new()).await;
    for name in [
        "GITHUB_TOKEN",
        "GH_TOKEN",
        "BUN_CONFIG_REGISTRY",
        "npm_config_registry",
    ] {
        rt.env.vars.push((name.into(), "synthetic".into()));
    }
    let exe = if cfg!(windows) { "python" } else { "python3" };
    let probe = "import os; print(sum(k.upper() in ('GH_TOKEN','GITHUB_TOKEN','BUN_CONFIG_REGISTRY','NPM_CONFIG_REGISTRY') for k in os.environ))";
    let out = rt
        .env
        .command(Path::new(exe), s.home())
        .args(["-I", "-c", probe])
        .output(Duration::from_secs(5))
        .await
        .unwrap();
    assert!(out.status.success());
    assert_eq!(String::from_utf8(out.stdout).unwrap().trim(), "0");
    task.abort();
    let _ = task.await;
}
