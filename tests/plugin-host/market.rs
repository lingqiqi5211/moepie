use super::*;
use axum::routing::get;
use moepie_core::plugins::store::{
    Listing,
    market::{Market, folder_readme},
};
use std::{
    collections::BTreeSet,
    fs,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};
use tokio::{sync::Notify, time::timeout};

const LIST: &str = r#"{"plugins":[
  {"package":"@org/opencode-demo-auth","name":"Example Name","providers":["demo-ai","twin"],"community":true,"replaces":"demo-plan"},
  {"package":"@org/tools-scan","providers":["twin"],"community":true},
  {"package":"@org/page-about","community":true},
  {"package":"@org/agent-build","community":true},
  {"package":"@org/middleware-tags","community":true},
  {"package":"ignored"},{"package":"not valid","community":true}] }"#;
const OLD: &str = r#"{"plugins":[{"package":"old","community":true}]}"#;

#[tokio::test]
async fn aliases_are_separate_from_unverified_or_unavailable_sources() {
    let s = TestSandbox::new();
    let count = Arc::new(AtomicUsize::new(0));
    let seen = count.clone();
    let app = Router::new().route(
        "/list",
        get(move || {
            let index = seen.fetch_add(1, Ordering::Relaxed);
            async move { if index == 0 { LIST } else { "{}" } }
        }),
    );
    let (mut rt, server) = serve(&s, app).await;
    let live = Market::new(rt.clone());
    let catalog = live.read(false).await;
    assert!(catalog.complete);
    assert_eq!(catalog.plugins.len(), 5);
    let moved = [Listing {
        package: "@org/opencode-demo-auth".into(),
        aliases: vec!["retired".into()],
    }];
    for alias in [
        "demo",
        " DEMO ",
        "demo-ai",
        "demo-plan",
        "Example Name",
        "example-name",
        "ExampleName",
        "retired",
        "opencode-demo-auth",
    ] {
        assert_eq!(
            catalog.resolve(alias, &moved).unwrap(),
            "@org/opencode-demo-auth"
        );
    }
    for (name, expected) in [
        ("demo@2.5", "@org/opencode-demo-auth@2.5"),
        ("scan", "@org/tools-scan"),
        ("about", "@org/page-about"),
        ("build", "@org/agent-build"),
        ("tags", "@org/middleware-tags"),
        ("ignored", "ignored"),
    ] {
        assert_eq!(catalog.resolve(name, &[]).unwrap(), expected);
    }
    let err = catalog.resolve("twin", &[]).unwrap_err().to_string();
    assert!(err.contains("@org/opencode-demo-auth") && err.contains("@org/tools-scan"));
    assert!(catalog.resolve("npm:Bad Name", &[]).is_err());
    assert!(live.read(false).await.complete);
    assert!(!live.read(true).await.complete);
    let disk = Market::new(rt.clone()).read(false).await;
    assert!(!disk.complete);
    assert_eq!(
        disk.resolve("DEMO", &[]).unwrap(),
        "@org/opencode-demo-auth"
    );
    assert!(disk.resolve("unknown", &[]).is_err());
    for spec in ["@acme/demo", "./demo", "github:someone/demo", "npm:demo@1"] {
        assert_eq!(
            disk.resolve(spec, &[]).unwrap(),
            spec.trim_start_matches("npm:")
        );
    }
    rt.env
        .vars
        .push(("MAGPIE_PLUGIN_MARKET".into(), "off".into()));
    let offline = Market::new(rt);
    let built = offline.read(true).await;
    assert!(Arc::ptr_eq(&built.plugins, &offline.cached().await.plugins));
    assert!(built.plugins.len() >= 10);
    let mut names = BTreeSet::new();
    for p in built.plugins.iter() {
        assert!(names.insert(&p.package) && p.community);
        assert!(!p.summary["en"].is_empty() && !p.summary["zh"].is_empty());
        assert!(if p.kind == "middleware" {
            p.providers.is_empty() && p.replaces.is_empty()
        } else {
            !p.providers.is_empty() && !p.icon.is_empty()
        });
    }
    assert_eq!(
        built.resolve("WorkBuddy", &[]).unwrap(),
        "@magpie-community/opencode-workbuddy-auth"
    );
    assert_eq!(
        built.icon("opencode-antigravity-auth@3", "google"),
        Some("antigravity-color")
    );
    assert_eq!(
        built.icon("./other", "commandcode-plan"),
        Some("commandcode")
    );
    assert_eq!(built.icon("./other", "anthropic"), Some("claude-color"));
    assert_eq!(built.icon("unknown", "unknown"), None);
    assert_eq!(count.load(Ordering::Relaxed), 3);
    server.abort();
}

#[tokio::test]
async fn cancelled_waiter_does_not_cancel_the_shared_read_or_prefer_a_stale_mirror() {
    let s = TestSandbox::new();
    let gate = Arc::new(Notify::new());
    let ready = Arc::new(Notify::new());
    let (hold, seen) = (gate.clone(), ready.clone());
    let app = Router::new()
        .route(
            "/list",
            get(move || {
                let hold = hold.clone();
                async move {
                    hold.notified().await;
                    LIST
                }
            }),
        )
        .route(
            "/mirror",
            get(move || {
                seen.notify_one();
                async { OLD }
            }),
        );
    let (mut rt, server) = serve(&s, app).await;
    rt.mirror = true;
    let market = Market::new(rt);
    let cloned = market.clone();
    let task = tokio::spawn(async move { cloned.read(false).await });
    timeout(Duration::from_secs(2), ready.notified())
        .await
        .unwrap();
    task.abort();
    assert!(market.reading().await);
    gate.notify_one();
    assert_eq!(
        market.read(false).await.plugins[0].package,
        "@org/opencode-demo-auth"
    );
    assert!(!market.reading().await);
    assert_eq!(market.read(true).await.plugins[0].package, "old");
    server.abort();
}

#[test]
fn local_readme_prefers_markdown_and_caps_bytes() {
    let s = TestSandbox::new();
    let dir = s.path("pkg");
    fs::create_dir_all(&dir).unwrap();
    assert!(folder_readme(&dir).is_err());
    fs::write(dir.join("README.txt"), "second").unwrap();
    fs::write(dir.join("ReadME.MD"), "a".repeat(210 << 10)).unwrap();
    assert_eq!(folder_readme(&dir).unwrap().readme.len(), 200 << 10);
}
