//! Catalog refresh regressions with isolated homes and loopback endpoints.
#[path = "catalog/server.rs"]
mod server;
use jiff::Timestamp;
use moepie_core::{
    catalog::{FetchError, Fetcher, LiveCache, Metadata, MetadataCache, Schedule},
    providers::{ProviderFile, ProviderSettings, ProviderStore},
};
use moepie_unit_tests::TestSandbox;
use serde_json::value::to_raw_value;
use server::{Local, Server, ok, reply};
use std::fs;

const ROW: &str = r#"{"data":[{"id":"chat"}]}"#;
const API: &str = r#"{"vendor":{"models":{"api":{"limit":{"context":8000}}}}}"#;
fn at(t: i64) -> Timestamp {
    Timestamp::from_second(t).unwrap()
}
fn provider(base: &str) -> ProviderSettings {
    let mut p = ProviderSettings::new("sample");
    p.endpoints.chat = Some(format!("{base}/v1"));
    p.discovery
        .insert("refreshEvery".into(), to_raw_value("1h").unwrap());
    p
}
#[tokio::test]
async fn rollback_allows_future_generations_but_rejects_slow_replies() {
    let s = Server::new([ok(ROW), ok(API), ok(ROW), ok(API), ok(API)]).await;
    let home = TestSandbox::new();
    let root = home.path("db");
    let p = provider(&s.base);
    let live = LiveCache::new(&root, &p.id);
    let meta = MetadataCache::new(&root);
    let f = Fetcher::new(&Local);
    let db = Metadata::default();
    for t in [Timestamp::MAX, at(20)] {
        live.refresh(&f, &p, &db, t).await.unwrap();
        meta.refresh(&f, &s.base, t).await.unwrap();
    }
    let mut slow = (*live.load().unwrap().unwrap().value).clone();
    slow.fetched_at = Some(at(10).to_string());
    assert_eq!(live.store(slow), Err(FetchError::Conflict));
    assert_eq!(
        meta.refresh(&f, &s.base, at(10)).await.err(),
        Some(FetchError::Conflict)
    );
    assert_eq!(
        live.load().unwrap().unwrap().value.timestamp(),
        Some(at(20))
    );
    assert_eq!(meta.load().unwrap().fetched, Some(at(20)));
    s.finish().await;
}
#[test]
fn rollback_resets_due_dates_and_retry_throttles() {
    let p = provider("https://example.invalid");
    let mut schedule = Schedule::default();
    for t in [at(100), at(20)] {
        assert!(schedule.list_due(&p, Some(at(200)), t));
        assert!(schedule.metadata_due(Some(at(200)), false, t));
        schedule.metadata_finished(false);
        assert!(!schedule.list_due(&p, None, t));
        assert!(!schedule.metadata_due(None, false, t));
    }
}
#[tokio::test]
async fn restart_without_backup_repairs_only_after_a_valid_download() {
    for bad in ["", "{", "null"] {
        let home = TestSandbox::new();
        let root = home.path("db");
        let s = Server::new([reply(503, ""), ok(ROW), reply(503, ""), ok(API)]).await;
        let p = provider(&s.base);
        let f = Fetcher::new(&Local);
        let db = Metadata::default();
        let live = LiveCache::new(&root, &p.id);
        let meta = MetadataCache::new(&root);
        let api = root.join("models.dev.json");
        fs::create_dir_all(live.path().parent().unwrap()).unwrap();
        fs::write(live.path(), bad).unwrap();
        fs::write(&api, bad).unwrap();
        assert_eq!(
            live.refresh(&f, &p, &db, at(1)).await.err(),
            Some(FetchError::Status(503))
        );
        assert_eq!(fs::read_to_string(live.path()).unwrap(), bad);
        live.refresh(&f, &p, &db, at(2)).await.unwrap();
        assert_eq!(
            LiveCache::new(&root, &p.id)
                .load()
                .unwrap()
                .unwrap()
                .value
                .models[0]
                .id,
            "chat"
        );
        assert_eq!(
            meta.refresh(&f, &s.base, at(1)).await.err(),
            Some(FetchError::Status(503))
        );
        assert_eq!(fs::read_to_string(&api).unwrap(), bad);
        meta.refresh(&f, &s.base, at(2)).await.unwrap();
        assert_eq!(
            MetadataCache::new(&root)
                .load()
                .unwrap()
                .metadata
                .context("api"),
            8000
        );
        let path = home.path("providers.json");
        fs::write(&path, bad).unwrap();
        assert!(
            ProviderFile::create(&path)
                .and_then(|store| store.insert(p))
                .is_err()
        );
        assert_eq!(fs::read_to_string(path).unwrap(), bad);
        s.finish().await;
    }
}
