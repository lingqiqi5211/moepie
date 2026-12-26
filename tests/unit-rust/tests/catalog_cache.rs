#[path = "catalog/server.rs"]
mod server;
use jiff::Timestamp;
use moepie_core::{
    catalog::{
        Discovery, FetchError, Fetcher, LiveCache, Metadata, MetadataCache, Preferences,
        RefreshInput, Schedule, refresh_interval,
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
async fn redirect_never_connects_to_the_target_with_or_without_a_key() {
    use tokio::{net::TcpListener, time::timeout};
    for keyed in [true, false] {
        let target = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = target.local_addr().unwrap();
        let source = Server::new([format!(
            "HTTP/1.1 302 Found\r\nLocation: http://{address}/trap\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        )]).await;
        let mut p = provider(&source.base);
        if keyed {
            p.add_key("example-only", None).unwrap();
        }
        let f = Fetcher::new(&Local);
        let db = Metadata::default();
        let result = tokio::select! {
            result = f.fetch(&p, &db, None, at(1)) => result,
            _ = target.accept() => panic!("redirect destination received a connection"),
        };
        assert_eq!(result.err(), Some(FetchError::Status(302)));
        let sent = source.finish().await;
        assert_eq!(sent[0].contains("x-api-key: example-only"), keyed);
        assert!(
            timeout(Duration::from_millis(30), target.accept())
                .await
                .is_err()
        );
    }
}

#[tokio::test]
async fn twenty_unfinished_pages_preserve_the_last_complete_list() {
    let pages = (1..=20).map(|n| {
        ok(&format!(
            r#"{{"data":[{{"id":"item{n}"}}],"has_more":true,"last_id":"cursor{n}"}}"#
        ))
    });
    let s = Server::new(std::iter::once(ok(FIRST)).chain(pages)).await;
    let home = TestSandbox::new();
    let p = provider(&s.base);
    let cache = LiveCache::new(&home.path("db"), &p.id);
    let f = Fetcher::new(&Local);
    let db = Metadata::default();
    cache.refresh(&f, &p, &db, at(1)).await.unwrap();
    let saved = fs::read(cache.path()).unwrap();
    assert_eq!(
        cache.refresh(&f, &p, &db, at(2)).await.err(),
        Some(FetchError::Pagination)
    );
    assert_eq!(fs::read(cache.path()).unwrap(), saved);
    assert_eq!(cache.load().unwrap().unwrap().value.models[0].id, "first");
    let requests = s.finish().await;
    assert_eq!(requests.len(), 21);
    assert!(requests[20].contains("after_id=cursor19"));
}

#[test]
fn valid_timestamp_cannot_make_an_empty_list_readable_or_writable() {
    let home = TestSandbox::new();
    let cache = LiveCache::new(&home.path("db"), "sample");
    let empty = moepie_core::catalog::Live {
        fetched_at: Some(at(1).to_string()),
        ..Default::default()
    };
    assert_eq!(empty.timestamp(), Some(at(1)));
    assert_eq!(cache.store(empty.clone()), Err(FetchError::Empty));
    assert!(!cache.path().exists());
    fs::create_dir_all(cache.path().parent().unwrap()).unwrap();
    fs::write(cache.path(), serde_json::to_vec(&empty).unwrap()).unwrap();
    assert_eq!(cache.load().err(), Some(FetchError::Cache));
}

#[tokio::test]
async fn disabled_keys_never_fall_back_to_anonymous_discovery() {
    let trap = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut p = provider(&format!("http://{}", trap.local_addr().unwrap()));
    for key in ["fixture-one", "fixture-two"] {
        p.add_key(key, None).unwrap();
    }
    for k in &mut p.keys {
        k.enabled = false;
    }
    let f = Fetcher::new(&Local);
    let db = Metadata::default();
    tokio::select! {
        r=f.fetch(&p,&db,None,at(1))=>assert_eq!(r.err(),Some(FetchError::Denied)),
        _=trap.accept()=>panic!("anonymous request attempted"),
    }
    assert!(
        tokio::time::timeout(Duration::from_millis(30), trap.accept())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn overlapping_refresh_returns_busy_without_a_second_connection() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let p = provider(&format!("http://{}", listener.local_addr().unwrap()));
    let home = TestSandbox::new();
    let cache = LiveCache::new(&home.path("db"), &p.id);
    let f = Fetcher::new(&Local).with_timeout(Duration::from_secs(5));
    let db = Metadata::default();
    let first = cache.refresh(&f, &p, &db, at(1));
    tokio::pin!(first);
    let mut conn = tokio::select! {
        _=&mut first=>panic!("first request ended before the server accepted it"),
        result=listener.accept()=>result.unwrap().0,
    };
    let mut bytes = Vec::new();
    while !bytes.windows(4).any(|w| w == b"\r\n\r\n") {
        tokio::select! {
            _=&mut first=>panic!("first request ended before response"),
            n=conn.read_buf(&mut bytes)=>assert!(n.unwrap()>0 && bytes.len()<16384),
        }
    }
    tokio::select! {
        r=cache.refresh(&f,&p,&db,at(2))=>assert_eq!(r.err(),Some(FetchError::Busy)),
        _=listener.accept()=>panic!("a second request reached the server"),
    }
    conn.write_all(ok(FIRST).as_bytes()).await.unwrap();
    assert_eq!(first.await.unwrap().live.models[0].id, "first");
    assert!(
        tokio::time::timeout(Duration::from_millis(30), listener.accept())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn ordinary_unauthorized_does_not_retry_or_learn_a_header() {
    let s = Server::new([reply(401, "invalid credentials"), ok(FIRST)]).await;
    let mut p = ProviderSettings::new("sample");
    p.endpoints.anthropic = Some(s.base.clone());
    p.discovery.insert(
        "modelsURL".into(),
        to_raw_value(&format!("{}/v1/models", s.base)).unwrap(),
    );
    p.add_key("fixture-auth", None).unwrap();
    let f = Fetcher::new(&Local);
    let db = Metadata::default();
    assert_eq!(
        f.fetch(&p, &db, None, at(1)).await.err(),
        Some(FetchError::Status(401))
    );
    let next = f.fetch(&p, &db, None, at(2)).await.unwrap();
    assert!(next.learned_auth.is_none());
    let calls = s.finish().await;
    assert_eq!(calls.len(), 2);
    assert!(
        calls
            .iter()
            .all(|h| h.contains("authorization: bearer fixture-auth")
                && h.contains("x-api-key: fixture-auth"))
    );
}

#[tokio::test]
async fn key_region_version_repair_never_updates_the_provider_base() {
    use moepie_core::providers::Protocol;
    // The shipped plan already has /v1. Also exercise this test with a
    // versionless plan fixture, where the second candidate supplies /v1.
    let plan = moepie_core::providers::presets()
        .get("stepfun")
        .unwrap()
        .regions
        .iter()
        .find(|r| r.id == "api")
        .unwrap();
    let versioned = plan.chat.as_deref().unwrap().ends_with("/v1");
    let mut pages = vec![];
    if !versioned {
        pages.push(reply(404, ""));
    }
    pages.push(ok(FIRST));
    let s = Server::new(pages).await;
    let mut p = ProviderSettings::from_preset("stepfun", None).unwrap();
    p.endpoints = Default::default();
    let own = format!("{}/custom", s.base);
    p.endpoints.chat = Some(own.clone());
    let id = p.add_key("fixture-plan", None).unwrap();
    p.set_key_plan(&id, Some("api")).unwrap();
    p.keys[0].protocol = Some(Protocol::Chat);
    let home = TestSandbox::new();
    let store = ProviderFile::create(&home.path("providers.json")).unwrap();
    let p = store.insert(p).unwrap().providers[0].clone();
    assert!(p.key_region(&p.keys[0]).is_some());
    let db = Metadata::default();
    let r = Fetcher::new(&Local)
        .fetch(&p, &db, None, at(1))
        .await
        .unwrap();
    assert_eq!(r.added_version, None);
    r.apply(
        &store,
        RefreshInput {
            source: &p,
            old: None,
            prefs: &Preferences::default(),
            db: &db,
        },
    )
    .unwrap();
    assert_eq!(
        store.reload().unwrap().providers[0].endpoints.chat.as_ref(),
        Some(&own)
    );
    let calls = s.finish().await;
    assert_eq!(calls.len(), if versioned { 1 } else { 2 });
    assert!(calls.last().unwrap().starts_with("get /v1/models "));
}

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
fn missing_labs_obeys_failure_backoff_then_resumes_six_hour_cadence() {
    let mut s = Schedule::default();
    let mut now = 21600;
    assert!(!s.metadata_due(Some(at(0)), true, at(now - 1)));
    assert!(s.metadata_due(Some(at(0)), true, at(now)));
    for retry in [120, 240, 480, 960, 1920, 3600, 3600] {
        assert_eq!(s.metadata_finished(false).as_secs(), retry as u64);
        now += retry;
        assert!(!s.metadata_due(Some(at(0)), true, at(now - 1)));
        assert!(s.metadata_due(Some(at(0)), true, at(now)), "retry {retry}");
    }
    assert_eq!(s.metadata_finished(true).as_secs(), 3600);
    assert!(!s.metadata_due(Some(at(0)), true, at(now + 21599)));
    assert!(s.metadata_due(Some(at(0)), true, at(now + 21600)));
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
    r.apply(
        &file,
        RefreshInput {
            source: &p,
            old: None,
            prefs: &prefs,
            db: &db,
        },
    )
    .unwrap();
    let after = file.reload().unwrap().providers[0].clone();
    assert_eq!(after.models, ["new-x", "demo-1", "a", "b"]);
    r.apply(
        &file,
        RefreshInput {
            source: &after,
            old: Some(&r.live),
            prefs: &prefs,
            db: &db,
        },
    )
    .unwrap();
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
    let input = |source, old| RefreshInput {
        source,
        old,
        prefs: &prefs,
        db: &db,
    };
    a.apply(&file, input(&p, None)).unwrap();
    let q = file.reload().unwrap().providers[0].clone();
    assert_eq!(q.endpoints.chat, Some(format!("{}/v1", s.base)));
    assert!(a.apply(&file, input(&p, None)).is_err());
    let b = f.fetch(&q, &db, Some(&a.live), at(2)).await.unwrap();
    b.apply(&file, input(&q, Some(&a.live))).unwrap();
    let q = file.reload().unwrap().providers[0].clone();
    assert_eq!(q.models, ["new-1", "manual"]);
    let c = f.fetch(&q, &db, Some(&b.live), at(3)).await.unwrap();
    c.apply(&file, input(&q, Some(&b.live))).unwrap();
    assert_eq!(
        file.reload().unwrap().providers[0].models,
        ["manual", "first"]
    );
    s.finish().await;
}
