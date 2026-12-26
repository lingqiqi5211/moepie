use super::*;
use moepie_core::catalog::{Discovery, Live, LiveCache, Model};

fn setup(base: &str) -> (TestSandbox, LiveCache) {
    assert!(!base.ends_with(":3425") && !base.ends_with(":3430"));
    let s = fixture();
    let mut p = ProviderSettings::new("relay");
    p.endpoints.chat = Some(format!("{base}/v1"));
    p.models = vec!["a".into()];
    p.add_key("synthetic-refresh", None).unwrap();
    providers(&s).insert(p).unwrap();
    let cache = LiveCache::new(&s.path("v2"), "relay");
    cache
        .store(Live {
            models: vec![Model {
                id: "a".into(),
                ..Default::default()
            }],
            fetched_at: Some("2026-12-24T00:00:00Z".into()),
            ..Default::default()
        })
        .unwrap();
    (s, cache)
}
const LIST: &str = r#"{"data":[{"id":"b"}]}"#;

#[tokio::test]
async fn refresh_repairs_a_corrupt_disposable_listing() {
    let upstream = server::Server::new([server::ok(LIST)]).await;
    let base = upstream.base.clone();
    tokio::task::spawn_blocking(move || {
        let (s, cache) = setup(&base);
        fs::write(cache.path(), b"broken").unwrap();
        fs::write(cache.path().with_added_extension("bak"), b"broken").unwrap();
        assert!(invoke(&s, "provider refresh relay").contains("1 models from"));
        assert_eq!(
            LiveCache::new(&s.path("v2"), "relay")
                .load()
                .unwrap()
                .unwrap()
                .value
                .models[0]
                .id,
            "b"
        );
    })
    .await
    .unwrap();
    assert_eq!(upstream.finish().await.len(), 1);
}

#[tokio::test]
async fn later_cache_commit_cancels_an_inflight_selection_change() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (s, cache) = setup(&format!("http://{}", listener.local_addr().unwrap()));
    let before = fs::read(s.path("v2/providers.json")).unwrap();
    let root = s.home().to_owned();
    let pending =
        tokio::task::spawn_blocking(move || run(&root, &["provider", "refresh", "relay"]));
    let (mut conn, _) = tokio::time::timeout(std::time::Duration::from_secs(10), listener.accept())
        .await
        .unwrap()
        .unwrap();
    let mut buf = [0; 2048];
    let n = conn.read(&mut buf).await.unwrap();
    assert!(buf[..n].starts_with(b"GET /v1/models"));
    // The background owner publishes a different generation before the
    // pending CLI response can suspend the previously selected model.
    let mut live = (*cache.load().unwrap().unwrap().value).clone();
    live.fetched_at = Some("2026-12-25T00:00:00Z".into());
    LiveCache::new(&s.path("v2"), "relay").store(live).unwrap();
    let winner = fs::read(cache.path()).unwrap();
    conn.write_all(server::ok(LIST).as_bytes()).await.unwrap();
    conn.shutdown().await.unwrap();
    let result = pending.await.unwrap();
    assert_eq!(fs::read(s.path("v2/providers.json")).unwrap(), before);
    assert_eq!(fs::read(cache.path()).unwrap(), winner);
    assert!(result.unwrap_err().to_string().contains("changed"));
}

#[tokio::test]
async fn failed_provider_edit_leaves_the_delta_for_the_next_refresh() {
    let upstream = server::Server::new([server::ok(LIST), server::ok(LIST)]).await;
    let base = upstream.base.clone();
    tokio::task::spawn_blocking(move || {
        let (s, cache) = setup(&base);
        let backup = s.path("v2/providers.json.bak");
        fs::remove_file(&backup).unwrap();
        fs::create_dir(&backup).unwrap();
        let before = fs::read(cache.path()).unwrap();
        let err = run(s.home(), &["provider", "refresh", "relay"]).unwrap_err();
        assert!(err.to_string().contains("preserve"), "{err}");
        assert_eq!(fs::read(cache.path()).unwrap(), before);
        assert_eq!(providers(&s).snapshot().providers[0].models, ["a"]);
        fs::remove_dir(backup).unwrap();
        assert!(invoke(&s, "provider refresh relay").contains("1 models from"));
        let set = providers(&s).snapshot();
        assert!(set.providers[0].models.is_empty());
        assert_eq!(Discovery::read(&set.providers[0]).unwrap().delisted, ["a"]);
        assert_eq!(cache.load().unwrap().unwrap().value.models[0].id, "b");
    })
    .await
    .unwrap();
    assert_eq!(upstream.finish().await.len(), 2);
}

#[tokio::test]
async fn failed_cache_write_is_reported_after_the_provider_is_saved() {
    let upstream = server::Server::new([server::ok(LIST)]).await;
    let base = upstream.base.clone();
    tokio::task::spawn_blocking(move || {
        let (s, cache) = setup(&base);
        let backup = cache.path().with_added_extension("bak");
        fs::remove_file(&backup).unwrap();
        fs::create_dir(backup).unwrap();
        let err = run(s.home(), &["provider", "refresh", "relay"]).unwrap_err();
        assert!(err.to_string().contains("cache"), "{err}");
        assert_eq!(cache.load().unwrap().unwrap().value.models[0].id, "a");
        assert_eq!(
            Discovery::read(&providers(&s).snapshot().providers[0])
                .unwrap()
                .delisted,
            ["a"]
        );
    })
    .await
    .unwrap();
    assert_eq!(upstream.finish().await.len(), 1);
}
