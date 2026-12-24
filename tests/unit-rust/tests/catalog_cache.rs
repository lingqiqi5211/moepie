#[path = "catalog/server.rs"]
mod server;
use jiff::Timestamp;
use moepie_core::{
    catalog::{
        Discovery, FetchError, Fetcher, LiveCache, Metadata, MetadataCache, Preferences, Schedule,
        refresh_interval,
    },
    providers::{ProviderFile, ProviderSettings, ProviderStore},
};
use moepie_unit_tests::TestSandbox;
use serde_json::value::to_raw_value;
use server::{Local, Server, ok, reply};
use std::{fs, path::Path, time::Duration};
fn at(n: i64) -> Timestamp {
    Timestamp::from_second(n).unwrap()
}
fn provider(base: &str) -> ProviderSettings {
    let mut p = ProviderSettings::new("sample");
    p.endpoints.chat = Some(format!("{base}/v1"));
    p
}
const FIRST: &str = r#"{"data":[{"id":"first"}]}"#;
const MORE: &str = r#"{"data":[{"id":"part"}],"has_more":true,"last_id":"p"}"#;
#[tokio::test]
async fn incomplete_http_responses_leave_disk_and_memory_unchanged() {
    let s = Server::new([
        ok(FIRST),
        ok("html"),
        reply(401, "credential rejected"),
        ok(r#"{"data":[]}"#),
        "HTTP/1.1 200 OK\r\nContent-Length: 4000\r\n\r\n{\"data\":[{\"id\":\"partial\"}]}".into(),
        "HTTP/1.1 200 OK\r\nContent-Length: 8388609\r\n\r\n".into(),
        ok(MORE),
        ok(MORE),
        ok(MORE),
        ok("invalid"),
        "hang".into(),
    ])
    .await;
    let p = provider(&s.base);
    let home = TestSandbox::new();
    let cache = LiveCache::new(&home.path("db"), &p.id);
    let f = Fetcher::new(&Local);
    let db = Metadata::default();
    cache.refresh(&f, &p, &db, at(1)).await.unwrap();
    let saved = fs::read(cache.path()).unwrap();
    for err in [
        FetchError::Malformed,
        FetchError::Status(401),
        FetchError::Empty,
        FetchError::Network,
        FetchError::TooLarge,
        FetchError::Pagination,
        FetchError::Malformed,
        FetchError::Timeout,
    ] {
        let f = Fetcher::new(&Local).with_timeout(Duration::from_millis(500));
        assert_eq!(cache.refresh(&f, &p, &db, at(2)).await.err(), Some(err));
        assert_eq!(fs::read(cache.path()).unwrap(), saved);
        assert_eq!(cache.load().unwrap().unwrap().value.models[0].id, "first");
    }
    assert_eq!(s.finish().await.len(), 11);
}
#[tokio::test]
async fn corrupt_or_empty_cache_reports_recovery_and_reuses_a_valid_copy() {
    let s = Server::new([ok(FIRST), ok(r#"{"data":[{"id":"next"}]}"#)]).await;
    let home = TestSandbox::new();
    let root = home.path("db");
    let p = provider(&s.base);
    let f = Fetcher::new(&Local);
    let db = Metadata::default();
    let cache = LiveCache::new(&root, &p.id);
    cache.refresh(&f, &p, &db, at(1)).await.unwrap();
    for bytes in ["broken", r#"{"models":[]}"#] {
        fs::write(cache.path(), bytes).unwrap();
        let copy = LiveCache::new(&root, &p.id).load().unwrap().unwrap();
        assert!(copy.problem.is_some());
        assert_eq!(copy.value.models[0].id, "first");
    }
    cache.refresh(&f, &p, &db, at(2)).await.unwrap();
    let v = cache.load().unwrap().unwrap();
    assert!(v.problem.is_none());
    assert_eq!(v.value.models[0].id, "next");
    s.finish().await;
}
#[tokio::test]
async fn two_processes_cannot_replace_a_newer_list_with_a_slow_reply() {
    const WORKER: &str = "MOEPIE_LIST_TEST_URL";
    if let Ok(base) = std::env::var(WORKER) {
        let t = std::env::var("TEST_TIME").unwrap().parse().unwrap();
        let res = LiveCache::new(Path::new("db"), "sample")
            .refresh(
                &Fetcher::new(&Local),
                &provider(&base),
                &Metadata::default(),
                at(t),
            )
            .await;
        assert!(res.is_ok() || t == 1 && res.err() == Some(FetchError::Conflict));
        return;
    }
    let home = TestSandbox::new();
    let first = Server::new([ok(FIRST)]).await;
    let next = Server::new([ok(r#"{"data":[{"id":"fresh"}]}"#)]).await;
    let run = |base: &str, t: &str| {
        home.command(std::env::current_exe().unwrap())
            .args([
                "two_processes_cannot_replace_a_newer_list_with_a_slow_reply",
                "--exact",
            ])
            .env(WORKER, base)
            .env("TEST_TIME", t)
            .output(Duration::from_secs(30))
    };
    let (a, b) = tokio::join!(run(&first.base, "1"), run(&next.base, "2"));
    for job in [a, b] {
        let job = job.unwrap();
        assert!(
            job.status.success(),
            "{}",
            String::from_utf8_lossy(&job.stdout)
        );
    }
    first.finish().await;
    next.finish().await;
    let cache = LiveCache::new(&home.path("db"), "sample");
    let live = cache.load().unwrap().unwrap().value;
    assert_eq!(live.models[0].id, "fresh");
    let mut stale = (*live).clone();
    stale.fetched_at = Some(at(1).to_string());
    assert_eq!(cache.store(stale), Err(FetchError::Conflict));
}
#[tokio::test]
async fn online_vendor_and_labs_updates_fall_back_independently() {
    let s = Server::new([
        ok(r#"{"a":{"models":{"id":{"limit":{"context":12345}}}}}"#),
        ok(r#"{"lab/extra":{"limit":{"context":45678}}}"#),
        ok(r#"{"a":{"models":{"id":{"limit":{"context":9000}}}}}"#),
        ok("{}"),
        ok("{}"),
        reply(503, "unavailable"),
    ])
    .await;
    let home = TestSandbox::new();
    let cache = MetadataCache::new(&home.path("db"));
    let f = Fetcher::new(&Local);
    let api = format!("{}/api.json", s.base);
    assert!(cache.load().unwrap().metadata.lists("gpt-5.5"));
    let data = cache.refresh(&f, &api, at(1)).await.unwrap();
    assert!(data.problem.is_none() && data.has_labs);
    assert_eq!(data.metadata.context("id"), 12345);
    let data = cache.refresh(&f, &api, at(2)).await.unwrap();
    assert!(data.problem.is_some());
    assert_eq!(data.metadata.context("extra"), 45678);
    assert_eq!(
        cache.refresh(&f, &api, at(3)).await.err(),
        Some(FetchError::Malformed)
    );
    let disk = cache.load().unwrap();
    assert_eq!(disk.fetched, Some(at(2)));
    assert_eq!(disk.metadata.context("id"), 9000);
    assert_eq!(s.finish().await.len(), 6);
}
#[test]
fn retry_windows_are_independent_and_respect_an_explicit_off() {
    assert_eq!(
        refresh_interval("1h30m").unwrap(),
        Some(Duration::from_secs(5400))
    );
    assert_eq!(
        refresh_interval("0.5d").unwrap(),
        Some(Duration::from_secs(43200))
    );
    assert!(refresh_interval("9m").is_err());
    let mut s = Schedule::default();
    let mut p = provider("https://example.invalid");
    p.discovery
        .insert("refreshEvery".into(), to_raw_value("30m").unwrap());
    assert!(!s.list_due(&p, Some(at(1)), at(1800)));
    assert!(s.list_due(&p, Some(at(1)), at(1801)));
    assert!(!s.list_due(&p, None, at(2700)));
    assert!(s.list_due(&p, None, at(2701)));
    p.preset = Some("opencode-zen".into());
    p.discovery
        .insert("refreshEvery".into(), to_raw_value("off").unwrap());
    assert!(!s.list_due(&p, None, at(86400)));
    assert!(!s.metadata_due(Some(at(0)), false, at(86399)));
    assert!(s.metadata_due(Some(at(0)), true, at(21600)));
    assert_eq!(s.metadata_finished(false).as_secs(), 120);
    assert!(!s.metadata_due(None, false, at(21719)));
    assert!(s.metadata_due(None, false, at(21720)));
    assert_eq!(s.metadata_finished(false).as_secs(), 240);
    assert_eq!(s.metadata_finished(true).as_secs(), 3600);
}
#[tokio::test]
async fn auto_include_preserves_the_bounded_implicit_selection() {
    for bad in ["no-star", "re:", "re:("] {
        assert!(Discovery::clean_rules(&[bad.into()]).is_err());
    }
    let rules = Discovery::clean_rules(&[
        "".into(),
        " new-* ".into(),
        "new-*".into(),
        "re:demo-[0-9]".into(),
    ])
    .unwrap();
    assert_eq!(rules, ["new-*", "re:demo-[0-9]"]);
    let s = Server::new([ok(
        r#"{"data":[{"id":"a"},{"id":"b"},{"id":"c"},{"id":"new-x"},{"id":"demo-1"}]}"#,
    )])
    .await;
    let home = TestSandbox::new();
    let file = ProviderFile::create(&home.path("providers.json")).unwrap();
    let mut p = provider(&s.base);
    p.add_key("fixture", None).unwrap();
    p.discovery
        .insert("autoInclude".into(), to_raw_value(&rules).unwrap());
    let p = file.insert(p).unwrap().providers[0].clone();
    let db = Metadata::default();
    let prefs = Preferences {
        default_model_limit: Some(2),
        ..Default::default()
    };
    let r = Fetcher::new(&Local)
        .fetch(&p, &db, None, at(1))
        .await
        .unwrap();
    r.apply(&file, &p, None, &prefs, &db).unwrap();
    let after = file.reload().unwrap().providers[0].clone();
    assert_eq!(after.models, ["new-x", "demo-1", "a", "b"]);
    r.apply(&file, &after, Some(&r.live), &prefs, &db).unwrap();
    assert_eq!(
        after.revision(),
        file.reload().unwrap().providers[0].revision()
    );
    s.finish().await;
}
#[tokio::test]
async fn repaired_bases_and_pick_changes_require_the_original_revision() {
    let s = Server::new([
        reply(404, "missing"),
        ok(FIRST),
        ok(r#"{"data":[{"id":"new-1"}]}"#),
        ok(FIRST),
    ])
    .await;
    let home = TestSandbox::new();
    let file = ProviderFile::create(&home.path("providers.json")).unwrap();
    let mut p = provider(&s.base);
    p.endpoints.chat = Some(s.base.clone());
    p.models = vec!["first".into(), "manual".into()];
    p.discovery
        .insert("autoInclude".into(), to_raw_value(&["new-*"]).unwrap());
    p.add_key("test", None).unwrap();
    let p = file.insert(p).unwrap().providers[0].clone();
    let db = Metadata::default();
    let f = Fetcher::new(&Local);
    let prefs = Preferences::default();
    let a = f.fetch(&p, &db, None, at(1)).await.unwrap();
    a.apply(&file, &p, None, &prefs, &db).unwrap();
    let q = file.reload().unwrap().providers[0].clone();
    assert_eq!(q.endpoints.chat, Some(format!("{}/v1", s.base)));
    assert!(a.apply(&file, &p, None, &prefs, &db).is_err());
    let b = f.fetch(&q, &db, Some(&a.live), at(2)).await.unwrap();
    b.apply(&file, &q, Some(&a.live), &prefs, &db).unwrap();
    let q = file.reload().unwrap().providers[0].clone();
    assert_eq!(q.models, ["new-1", "manual"]);
    let c = f.fetch(&q, &db, Some(&b.live), at(3)).await.unwrap();
    c.apply(&file, &q, Some(&b.live), &prefs, &db).unwrap();
    assert_eq!(
        file.reload().unwrap().providers[0].models,
        ["manual", "first"]
    );
    s.finish().await;
}
