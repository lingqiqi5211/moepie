//! Catalog refresh regressions with isolated homes and loopback endpoints.
#[path = "catalog/server.rs"]
mod server;
use jiff::Timestamp;
use moepie_core::{
    catalog::{
        Discovery, FetchError, Fetcher, LiveCache, Metadata, MetadataCache, Preferences,
        RefreshInput, Schedule,
    },
    providers::{ProviderFile, ProviderSettings, ProviderStore},
};
use moepie_unit_tests::TestSandbox;
use serde_json::value::to_raw_value;
use server::{Local, Server, ok, reply};
use std::fs;

const ROW: &str = r#"{"data":[{"id":"chat"}]}"#;
const API: &str = r#"{"vendor":{"models":{"api":{"limit":{"context":8000}}}}}"#;
const GEM: &str = r#"{"models":[{"name":"models/gemini-demo","supportedGenerationMethods":["generateContent"]}]}"#;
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
fn restore_rechecks_current_primary_and_backup_without_using_memory() {
    let home = TestSandbox::new();
    let cache = LiveCache::new(&home.path("db"), "sample");
    let path = cache.path();
    let backup = path.with_added_extension("bak");
    let bytes = br#"{"models":[{"id":"old"}],"fetchedAt":"1970-01-01T00:00:01Z"}"#;
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&backup, bytes).unwrap();
    fs::write(path, "{").unwrap();
    assert!(cache.load().unwrap().unwrap().problem.is_some());
    let newer = br#"{"models":[{"id":"new"}],"fetchedAt":"1970-01-01T00:00:02Z"}"#;
    fs::write(path, newer).unwrap();
    cache.restore_backup().unwrap();
    assert_eq!(fs::read(path).unwrap(), newer);
    fs::remove_file(path).unwrap();
    cache.restore_backup().unwrap();
    assert!(!path.exists());
    fs::write(path, "{").unwrap();
    fs::write(&backup, "{}").unwrap();
    assert_eq!(cache.restore_backup(), Err(FetchError::Cache));
    assert_eq!(fs::read(path).unwrap(), b"{");
    fs::remove_file(&backup).unwrap();
    assert_eq!(cache.restore_backup(), Err(FetchError::Cache));
    fs::write(&backup, newer).unwrap();
    cache.restore_backup().unwrap();
    assert_eq!(fs::read(path).unwrap(), newer);
    assert_eq!(fs::read(backup).unwrap(), newer);
    let bad: Vec<_> = fs::read_dir(path.parent().unwrap())
        .unwrap()
        .flatten()
        .filter(|f| f.file_name().to_string_lossy().contains(".bad-"))
        .map(|f| fs::read(f.path()).unwrap())
        .collect();
    assert_eq!(bad, [b"{"]);
}

#[test]
fn inaccessible_archive_does_not_block_restoring_the_primary() {
    let home = TestSandbox::new();
    let cache = LiveCache::new(&home.path("db"), "sample");
    let path = cache.path();
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let good = br#"{"models":[{"id":"new"}],"fetchedAt":"1970-01-01T00:00:02Z"}"#;
    fs::write(path.with_added_extension("bak"), good).unwrap();
    fs::write(path, "{").unwrap();
    let old = path.with_added_extension("bad-19700101-000000");
    fs::write(&old, "[").unwrap();
    #[cfg(windows)]
    let _locked = {
        use std::os::windows::fs::OpenOptionsExt;
        fs::File::options()
            .read(true)
            .share_mode(0)
            .open(&old)
            .unwrap()
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&old, fs::Permissions::from_mode(0o0)).unwrap();
    }
    cache.restore_backup().unwrap();
    assert_eq!(fs::read(path).unwrap(), good);
    let copies = fs::read_dir(path.parent().unwrap())
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains(".bad-") && e.path() != old)
        .map(|e| fs::read(e.path()).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(copies, [b"{"]);
}

#[test]
fn restoration_reuses_only_a_matching_private_archive_for_this_file() {
    let home = TestSandbox::new();
    let cache = LiveCache::new(&home.path("db"), "sample");
    let path = cache.path();
    let dir = path.parent().unwrap();
    fs::create_dir_all(dir).unwrap();
    let good = br#"{"models":[{"id":"new"}],"fetchedAt":"1970-01-01T00:00:02Z"}"#;
    fs::write(path.with_added_extension("bak"), good).unwrap();
    let archive = path.with_added_extension("bad-19700101-000000-2");
    fs::write(&archive, "{").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&archive, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(
            fs::metadata(&archive).unwrap().permissions().mode() & 0o077,
            0o044
        );
    }
    let stamp = fs::metadata(&archive).unwrap().modified().unwrap();
    let count = || {
        fs::read_dir(dir)
            .unwrap()
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().contains(".bad-"))
            .count()
    };
    fs::write(path, "{").unwrap();
    cache.restore_backup().unwrap();
    assert_eq!(count(), 1);
    assert_eq!(fs::metadata(&archive).unwrap().modified().unwrap(), stamp);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&archive).unwrap().permissions().mode() & 0o077,
            0
        );
        // The link's stored length and the target's contents both match the
        // damaged byte. Only the file type distinguishes it from an archive.
        fs::write(dir.join("x"), "[").unwrap();
        std::os::unix::fs::symlink("x", path.with_added_extension("bad-19700101-000001")).unwrap();
    }
    fs::write(dir.join("other.json.bad-19700101-000000"), "[").unwrap();
    fs::write(path.with_added_extension("bad-unrelated"), "[").unwrap();
    let initial = count();
    for _ in 0..2 {
        fs::write(path, "[").unwrap();
        cache.restore_backup().unwrap();
        assert_eq!(fs::read(path).unwrap(), good);
        assert_eq!(count(), initial + 1);
        assert_eq!(fs::read(&archive).unwrap(), b"{");
    }
}

#[cfg(windows)]
#[test]
fn failed_replacements_keep_one_copy_until_the_primary_is_released() {
    use std::os::windows::fs::OpenOptionsExt;
    let home = TestSandbox::new();
    let cache = LiveCache::new(&home.path("db"), "locked");
    let path = cache.path();
    let dir = path.parent().unwrap();
    fs::create_dir_all(dir).unwrap();
    let good = br#"{"models":[{"id":"ok"}],"fetchedAt":"1970-01-01T00:00:02Z"}"#;
    fs::write(path.with_added_extension("bak"), good).unwrap();
    fs::write(path, "{").unwrap();
    let held = fs::File::options()
        .read(true)
        .share_mode(3)
        .open(path)
        .unwrap();
    for _ in 0..2 {
        assert_eq!(cache.restore_backup(), Err(FetchError::Cache));
        assert_eq!(fs::read(path).unwrap(), b"{");
    }
    drop(held);
    cache.restore_backup().unwrap();
    assert_eq!(fs::read(path).unwrap(), good);
    let copies: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().contains(".bad-"))
        .map(|entry| fs::read(entry.path()).unwrap())
        .collect();
    assert_eq!(copies, [b"{"]);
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
#[test]
fn null_metadata_fields_do_not_hide_other_models() {
    let db=Metadata::parse(br#"{"other":{"models":null},"v":{"name":null,"api":null,"models":{"a":{"id":null,"name":null,"release_date":null,"status":null,"family":null,"reasoning_options":null,"modalities":null,"limit":null,"reasoning":null,"canonical_model_id":null,"provider":{"npm":null}},"b":{"limit":{"context":4096,"input":null,"output":null},"reasoning_options":[{"type":"effort","values":null}]}}}}"#,None).unwrap();
    assert_eq!(db.ids("v").collect::<Vec<_>>(), ["a", "b"]);
    assert_eq!(db.context("b"), 4096);
    assert!(
        Metadata::parse(
            br#"{"v":{"models":{"a":{"limit":{"context":9000.0}}}}}"#,
            None
        )
        .is_err()
    );
}
#[test]
fn null_selections_stay_explicitly_empty() {
    let prefs:Preferences=serde_json::from_str(r#"{"pickedModels":{"codex":null},"visible":{"a":null},"modelEfforts":{"a/b":null},"modelNames":null,"disabledModels":null}"#).unwrap();
    assert!(
        prefs.picked_models["codex"].is_empty()
            && prefs.visible["a"].is_empty()
            && prefs.model_efforts["a/b"].is_empty()
    );
    assert!(prefs.model_names.is_empty() && prefs.disabled_models.is_empty());
    let mut p = ProviderSettings::new("a");
    for k in ["delisted", "contexts"] {
        p.discovery.insert(k.into(), to_raw_value(&()).unwrap());
    }
    let d = Discovery::read(&p).unwrap();
    assert!(d.delisted.is_empty() && d.contexts.is_empty());
    assert!(serde_json::from_str::<Preferences>(r#"{"pickedModels":{"codex":false}}"#).is_err());
}
#[tokio::test]
async fn null_rows_and_empty_error_allow_valid_neighbors() {
    let s = Server::new([
        ok(r#"{"data":[null,{"id":"a"}]}"#),
        ok(r#"{"error":"","data":[{"id":"a"}]}"#),
        ok(r#"{"error":"bad","data":[{"id":"a"}]}"#),
    ])
    .await;
    let p = provider(&s.base);
    let f = Fetcher::new(&Local);
    let db = Metadata::default();
    for _ in 0..2 {
        assert_eq!(
            f.fetch(&p, &db, None, at(1)).await.unwrap().live.models[0].id,
            "a"
        );
    }
    assert_eq!(
        f.fetch(&p, &db, None, at(1)).await.err(),
        Some(FetchError::Malformed)
    );
    s.finish().await;
}
#[tokio::test]
async fn repaired_sides_survive_a_partial_outage_for_one_or_many_keys() {
    for count in [1, 2] {
        let answers = (0..count)
            .flat_map(|_| [reply(404, ""), ok(ROW), ok(GEM)])
            .chain((0..count).flat_map(|_| [reply(503, ""), ok(GEM)]));
        let s = Server::new(answers).await;
        let home = TestSandbox::new();
        let store = ProviderFile::create(&home.path("providers.json")).unwrap();
        let mut p = provider(&s.base);
        p.endpoints.chat = Some(s.base.clone());
        p.endpoints.gemini = Some(format!("{}/gem", s.base));
        for i in 0..count {
            p.add_key(&format!("fixture-{i}"), None).unwrap();
        }
        let p = store.insert(p).unwrap().providers[0].clone();
        let f = Fetcher::new(&Local);
        let db = Metadata::default();
        let first = f.fetch(&p, &db, None, at(1)).await.unwrap();
        first
            .apply(
                &store,
                RefreshInput {
                    source: &p,
                    old: None,
                    prefs: &Preferences::default(),
                    db: &db,
                },
            )
            .unwrap();
        let p = store.reload().unwrap().providers[0].clone();
        let repaired = format!("{}/v1", s.base);
        assert_eq!(p.endpoints.chat.as_ref(), Some(&repaired));
        for k in &p.keys {
            assert_eq!(first.live.sides[&k.id][&repaired], ["chat"]);
        }
        let second = f.fetch(&p, &db, Some(&first.live), at(2)).await.unwrap();
        assert!(second.live.models.iter().any(|m| m.id == "chat"));
        assert!(second.live.models.iter().any(|m| m.id == "gemini-demo"));
        s.finish().await;
    }
}
#[tokio::test]
async fn plan_key_learns_from_its_own_anthropic_endpoint() {
    use moepie_core::providers::Protocol;
    let s = Server::new([
        reply(401, "authorization and x-api-key cannot both be present"),
        ok(ROW),
    ])
    .await;
    let mut p = ProviderSettings::from_preset("stepfun", None).unwrap();
    p.endpoints = Default::default();
    p.endpoints.chat = Some(format!("{}/custom", s.base));
    let id = p.add_key("fixture-plan", None).unwrap();
    p.set_key_plan(&id, Some("api")).unwrap();
    p.keys[0].protocol = Some(Protocol::Messages);
    let result = Fetcher::new(&Local)
        .fetch(&p, &Metadata::default(), None, at(1))
        .await
        .unwrap();
    assert_eq!(result.learned_auth.as_deref(), Some("x-api-key"));
    let calls = s.finish().await;
    assert!(calls[0].contains("authorization:"));
    assert!(!calls[1].contains("authorization:") && calls[1].contains("x-api-key:"));
}
#[tokio::test]
async fn openrouter_anthropic_only_explains_the_namespace() {
    let mut p = ProviderSettings::new("router");
    p.endpoints.anthropic = Some("https://openrouter.ai/api".into());
    let error = Fetcher::new(&Local)
        .fetch(&p, &Metadata::default(), None, at(1))
        .await
        .err()
        .unwrap()
        .to_string();
    assert!(error.contains("anthropic/") && error.contains("https://openrouter.ai/api/v1"));
}
