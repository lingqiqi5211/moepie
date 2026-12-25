use moepie_core::{
    catalog::{LiveCache, Model},
    clock::{Clock, Timestamp},
    fs_store::{Access, write_atomic},
    gateway_settings::{GatewayFile, GatewaySettings, Inputs, Problem},
    providers::{ProviderFile, ProviderSettings, ProviderStore},
    routes::groups::{Group, GroupFile},
};
use moepie_gateway::live::{Generation, Live};
use moepie_server::live::Runtime;
use serde_json::{json, value::to_raw_value};
use std::{
    fs,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicI64, Ordering},
        mpsc,
    },
    thread,
};

#[derive(Default)]
struct Time {
    second: AtomicI64,
    pause: Mutex<Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>>,
}
impl Clock for Time {
    fn now(&self) -> Timestamp {
        let pause = self.pause.lock().unwrap().take();
        if let Some((entered, resume)) = pause {
            entered.send(()).unwrap();
            resume.recv().unwrap();
        }
        Timestamp::from_second(self.second.load(Ordering::SeqCst)).unwrap()
    }
}
fn provider(id: &str) -> ProviderSettings {
    let mut p = ProviderSettings::new(id);
    p.endpoints.chat = Some("https://example.invalid/v1".into());
    p.add_key("example-one", None).unwrap();
    p.models.push("model".into());
    p
}
fn initialize(root: &Path, p: ProviderSettings, settings: GatewaySettings) {
    Inputs::initialize(root, settings).unwrap();
    write_atomic(
        &root.join("v2/models.dev.json"),
        br#"{"fetched":"1970-01-01T00:00:00Z","api":{"maker":{"models":{"model":{}}}}}"#,
        Access::Private,
    )
    .unwrap();
    ProviderFile::open(&root.join("v2/providers.json"))
        .unwrap()
        .insert(p)
        .unwrap();
}
fn priced(n: u16) -> GatewaySettings {
    let mut s = GatewaySettings {
        port: n,
        ..Default::default()
    };
    s.preferences.model_prices.insert(
        "p/model".into(),
        to_raw_value(&json!({"input":n,"output":1,"cache_read":0,"cache_write":0})).unwrap(),
    );
    s.preferences
        .model_ids
        .insert("p/original".into(), n.to_string());
    s
}
fn coherent(g: &Generation) {
    let n = g.settings.port;
    assert_eq!(g.serial, u64::from(n) - 5000);
    assert_eq!(g.groups.model_ids()["p/original"], n.to_string());
    assert_eq!(
        g.prices
            .price("p", "model", Timestamp::UNIX_EPOCH)
            .unwrap()
            .base
            .input,
        f64::from(n)
    );
    assert_eq!(g.catalog.lookup("p/model").unwrap().provider, "p");
}
#[test]
fn unreadable_metadata_path_keeps_bundled_data_and_manual_routes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    initialize(root, provider("p"), priced(5001));
    let primary = root.join("v2/models.dev.json");
    std::fs::remove_file(&primary).unwrap();
    std::fs::create_dir(&primary).unwrap();
    std::fs::create_dir(primary.with_added_extension("bak")).unwrap();
    let runtime = Runtime::open(root, Arc::new(Time::default())).unwrap();
    coherent(&runtime.current());
    let inputs = Inputs::read(root, Timestamp::UNIX_EPOCH).unwrap();
    assert!(inputs.sources.problem.is_some());
    assert!(inputs.sources.metadata.lists("gpt-5.5"));
    let gateway = GatewayFile::open(root).unwrap();
    gateway
        .replace(&gateway.snapshot().revision(), priced(5002))
        .unwrap();
    assert!(runtime.reload().unwrap());
    coherent(&runtime.current());
}

#[test]
fn unreadable_cache_path_and_replaced_backup_do_not_block_publication() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    initialize(root, provider("p"), priced(5001));
    // A file in place of the directory can fail stat itself, before decoding.
    std::fs::write(root.join("v2/live"), "blocked").unwrap();
    let primary = root.join("v2/models.dev.json");
    let backup = primary.with_added_extension("bak");
    std::fs::copy(&primary, &backup).unwrap();
    std::fs::write(&primary, "{").unwrap();
    let runtime = Runtime::open(root, Arc::new(Time::default())).unwrap();
    coherent(&runtime.current());
    assert!(!runtime.poll().unwrap());
    let gateway = GatewayFile::open(root).unwrap();
    gateway
        .replace(&gateway.snapshot().revision(), priced(5002))
        .unwrap();
    assert!(runtime.reload().unwrap());
    coherent(&runtime.current());
    std::fs::write(&backup, br#"{"fetched":"1970-01-01T00:00:00Z","api":{"maker":{"models":{"model":{"limit":{"context":12345}}}}}}"#).unwrap();
    assert!(runtime.poll().unwrap());
    assert_eq!(
        runtime
            .current()
            .catalog
            .lookup("p/model")
            .unwrap()
            .model
            .context,
        12345
    );
    assert_eq!(runtime.current().serial, 3);
    assert_eq!(
        runtime
            .current()
            .catalog
            .lookup("p/model")
            .unwrap()
            .provider,
        "p"
    );
    assert!(!runtime.reload().unwrap());
}

#[test]
fn poll_tracks_a_listing_backup_and_primary_recovery_with_identical_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut p = provider("p");
    p.models.clear();
    initialize(root, p, Default::default());
    let cache = LiveCache::new(&root.join("v2"), "p");
    let listing = |id: &str| moepie_core::catalog::Live {
        fetched_at: Some(Timestamp::UNIX_EPOCH.to_string()),
        models: vec![Model {
            id: id.into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    cache.store(listing("first")).unwrap();
    fs::write(cache.path(), "{").unwrap();
    let runtime = Runtime::open(root, Arc::new(Time::default())).unwrap();
    assert!(runtime.current().catalog.lookup("p/first").is_some());
    let backup = cache.path().with_added_extension("bak");
    fs::write(
        &backup,
        serde_json::to_vec(&listing("replacement")).unwrap(),
    )
    .unwrap();
    assert!(runtime.poll().unwrap());
    assert!(runtime.current().catalog.lookup("p/first").is_none());
    assert!(runtime.current().catalog.lookup("p/replacement").is_some());
    fs::copy(&backup, cache.path()).unwrap();
    assert!(runtime.poll().unwrap(), "repair must clear the warning");
    assert!(!runtime.poll().unwrap());
}

#[test]
fn readers_pin_complete_generations_while_a_writer_is_building() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    initialize(root, provider("p"), priced(5001));
    let clock = Arc::new(Time::default());
    let runtime = Arc::new(Runtime::open(root, clock.clone()).unwrap());
    let store = GatewayFile::open(root).unwrap();
    let old = runtime.current();
    let edit = |n| {
        store
            .replace(&store.snapshot().revision(), priced(n))
            .unwrap()
    };
    edit(5002);
    let (entered, started) = mpsc::channel();
    let (resume, paused) = mpsc::channel();
    *clock.pause.lock().unwrap() = Some((entered, paused));
    let r = runtime.clone();
    let writer = thread::spawn(move || r.reload().unwrap());
    started.recv().unwrap();
    coherent(&runtime.current());
    resume.send(()).unwrap();
    assert!(writer.join().unwrap());
    thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                for _ in 0..2048 {
                    coherent(&runtime.current());
                    thread::yield_now();
                }
            });
        }
        for n in 5003..=5012 {
            edit(n);
            assert!(runtime.reload().unwrap());
            coherent(&runtime.current());
        }
    });
    coherent(&old);
    assert_eq!(old.settings.port, 5001);
    assert_eq!(runtime.current().serial, 12);
    let last = runtime.current();
    assert!(!runtime.reload().unwrap());
    assert!(Arc::ptr_eq(&last, &runtime.current()));
}

struct AtVerification {
    call: AtomicI64,
    file: GatewayFile,
}
impl Clock for AtVerification {
    fn now(&self) -> Timestamp {
        // open reads start/end, reload reads start/end. Edit after assembly,
        // just before checking the new version for publication.
        if self.call.fetch_add(1, Ordering::SeqCst) == 3 {
            self.file
                .replace(&self.file.snapshot().revision(), priced(55001))
                .unwrap();
        }
        Timestamp::UNIX_EPOCH
    }
}
#[test]
fn edit_during_build_is_seen_without_a_second_notification() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    initialize(root, provider("p"), priced(5001));
    let clock = Arc::new(AtVerification {
        call: AtomicI64::new(0),
        file: GatewayFile::open(root).unwrap(),
    });
    let runtime = Runtime::open(root, clock.clone()).unwrap();
    clock
        .file
        .replace(&clock.file.snapshot().revision(), priced(5002))
        .unwrap();
    assert!(runtime.reload().unwrap());
    assert_eq!(runtime.current().settings.port, 55001);
    assert_eq!(runtime.current().serial, 2);
    assert!(!runtime.poll().unwrap());
}

#[test]
fn timed_stops_expire_without_a_write_and_manual_disable_wins() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut p = provider("p");
    let key = p.add_key("example-two", None).unwrap();
    p.pause_key(
        &key,
        Timestamp::from_second(20).unwrap(),
        Timestamp::UNIX_EPOCH,
    )
    .unwrap();
    let mut settings = GatewaySettings::default();
    for id in ["p", "manual"] {
        settings
            .provider_off_until
            .insert(id.into(), Timestamp::from_second(10).unwrap());
    }
    initialize(root, p, settings);
    let mut manual = provider("manual");
    manual.enabled = false;
    ProviderFile::open(&root.join("v2/providers.json"))
        .unwrap()
        .insert(manual)
        .unwrap();
    let clock = Arc::new(Time::default());
    let runtime = Runtime::open(root, clock.clone()).unwrap();
    assert!(runtime.current().catalog.models().is_empty());
    let key_count = || {
        runtime
            .current()
            .catalog
            .listing("p")
            .unwrap()
            .plan_keys
            .iter()
            .flatten()
            .count()
    };
    assert_eq!(key_count(), 1);
    clock.second.store(9, Ordering::SeqCst);
    assert!(!runtime.poll().unwrap());
    clock.second.store(10, Ordering::SeqCst);
    assert!(runtime.poll().unwrap());
    assert!(runtime.current().catalog.lookup("p/model").is_some());
    assert!(!runtime.current().providers.get("manual").unwrap().enabled);
    clock.second.store(20, Ordering::SeqCst);
    assert!(runtime.poll().unwrap());
    assert_eq!(key_count(), 2);
    assert_eq!(runtime.current().serial, 3);
    assert!(runtime.pin().deadline().is_none());
}

#[test]
fn provider_group_catalog_and_proxy_changes_replace_only_complete_frames() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    initialize(root, provider("p"), GatewaySettings::default());
    let runtime = Runtime::open(root, Arc::new(Time::default())).unwrap();
    let old = runtime.pin();
    let groups = GroupFile::open(&root.join("v2/groups.json")).unwrap();
    let mut config = (*groups.snapshot()).clone();
    config.groups.push(Group {
        id: "g".into(),
        members: vec!["p/model".into()],
        ..Default::default()
    });
    groups
        .replace(&groups.snapshot().revision(), config)
        .unwrap();
    assert!(runtime.reload().unwrap());
    assert_eq!(runtime.current().groups.find("group/g").unwrap().1.len(), 1);
    let cache = LiveCache::new(&root.join("v2"), "p");
    cache
        .store(moepie_core::catalog::Live {
            fetched_at: Some(Timestamp::UNIX_EPOCH.to_string()),
            models: vec![Model {
                id: "new".into(),
                ..Default::default()
            }],
            ..Default::default()
        })
        .unwrap();
    assert!(runtime.reload().unwrap());
    assert_eq!(
        runtime.current().catalog.listing("p").unwrap().fetched_at,
        Some(Timestamp::UNIX_EPOCH)
    );
    let file = ProviderFile::open(&root.join("v2/providers.json")).unwrap();
    file.insert(provider("good")).unwrap();
    assert!(runtime.reload().unwrap());
    assert!(runtime.current().providers.get("good").is_some());
    assert!(Arc::ptr_eq(&runtime.pin().connections, &old.connections));
    let gateway = GatewayFile::open(root).unwrap();
    gateway
        .replace(
            &gateway.snapshot().revision(),
            GatewaySettings {
                proxy: "direct".into(),
                ..Default::default()
            },
        )
        .unwrap();
    assert!(runtime.reload().unwrap());
    assert!(!Arc::ptr_eq(&runtime.pin().connections, &old.connections));
    assert_eq!(runtime.current().serial, 5);
    assert!(old.generation.groups.find("group/g").is_none());
}

#[test]
fn bad_row_is_local_but_bad_envelopes_keep_the_previous_generation() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    initialize(root, provider("good"), GatewaySettings::default());
    let clock = Arc::new(Time::default());
    let runtime = Runtime::open(root, clock.clone()).unwrap();
    let path = root.join("v2/providers.json");
    let mut doc: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    doc["providers"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"incomplete"}));
    write_atomic(&path, &serde_json::to_vec(&doc).unwrap(), Access::Private).unwrap();
    assert!(runtime.reload().unwrap());
    assert_eq!(runtime.pin().skipped, [1]);
    assert!(runtime.current().catalog.lookup("good/model").is_some());
    let stable = runtime.current();
    let duplicate = json!({"version":1, "providers":[doc["providers"][0],doc["providers"][0]]});
    let saved = fs::read(&path).unwrap();
    write_atomic(
        &path,
        &serde_json::to_vec(&duplicate).unwrap(),
        Access::Private,
    )
    .unwrap();
    assert!(matches!(runtime.reload(), Err(Problem::Providers(_))));
    assert!(Arc::ptr_eq(&stable, &runtime.current()));
    write_atomic(&path, &saved, Access::Private).unwrap();
    for (file, bytes) in [
        (path, "{"),
        (root.join("v2/groups.json"), r#"{"version":55}"#),
        (GatewayFile::path(root), r#"{"version":2}"#),
    ] {
        let saved = fs::read(&file).unwrap();
        write_atomic(&file, bytes.as_bytes(), Access::Private).unwrap();
        assert!(runtime.reload().is_err());
        assert!(Arc::ptr_eq(&stable, &runtime.current()));
        write_atomic(&file, &saved, Access::Private).unwrap();
    }
    fs::remove_file(GatewayFile::path(root)).unwrap();
    assert!(matches!(
        Runtime::open(root, clock),
        Err(Problem::Settings(_))
    ));
    assert!(runtime.reload().is_err());
    assert!(Arc::ptr_eq(&stable, &runtime.current()));
}
