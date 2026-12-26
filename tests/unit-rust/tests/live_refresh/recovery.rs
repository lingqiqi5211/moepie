use super::*;
#[path = "commits.rs"]
mod commits;
use moepie_core::catalog::{LiveCache, MetadataCache, Model};
use serde_json::value::to_raw_value;
use std::{fs, path::Path};
use tokio::sync::Notify;

const API: &str = r#"{"maker":{"models":{"fresh":{"limit":{"context":12345}}}}}"#;
const LIST: &str = r#"{"data":[{"id":"gpt-4"},{"id":"gpt-5"}]}"#;

fn provider(id: &str, base: &str) -> ProviderSettings {
    let mut p = ProviderSettings::new(id);
    p.endpoints.chat = Some(format!("{base}/{id}/v1"));
    p.discovery
        .insert("refreshEvery".into(), to_raw_value("10m").unwrap());
    p.discovery
        .insert("autoInclude".into(), to_raw_value(&["gpt-*"]).unwrap());
    p.models.push("gpt-4".into());
    p
}
fn setup(root: &Path) -> ProviderFile {
    Inputs::initialize(root, Default::default()).unwrap();
    fs::write(
        root.join("v2/models.dev.json"),
        format!(r#"{{"fetched":"1970-01-01T00:00:00Z","api":{API}}}"#),
    )
    .unwrap();
    ProviderFile::open(&root.join("v2/providers.json")).unwrap()
}
fn open(root: &Path) -> Arc<Runtime> {
    Arc::new(Runtime::open(root, Arc::new(Time(Instant::now()))).unwrap())
}
fn serve(tcp: TcpListener, app: Router) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move { axum::serve(tcp, app).await.unwrap() })
}
#[tokio::test(start_paused = true)]
async fn corrupt_listing_keeps_manual_routes_and_heals_on_schedule() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let (tcp, base) = listener().await;
    let file = setup(root);
    file.insert(provider("p", &base)).unwrap();
    let cache = LiveCache::new(&root.join("v2"), "p");
    fs::create_dir_all(cache.path().parent().unwrap()).unwrap();
    fs::write(cache.path(), "{").unwrap();
    let runtime = open(root);
    assert_eq!(runtime.pin().skipped, Vec::<usize>::new());
    assert_eq!(
        runtime
            .current()
            .catalog
            .lookup("p/gpt-4")
            .unwrap()
            .provider,
        "p"
    );
    let server = serve(
        tcp,
        Router::new().route("/p/v1/models", axum::routing::get(|| async { LIST })),
    );
    let workers = Workers::with_metadata(runtime.clone(), base);
    let problems = workers.problems();
    assert!(problems.borrow().as_deref().unwrap().contains("listing"));
    yield_now().await;
    step(30).await;
    drive_until("repaired listing", || {
        runtime.current().catalog.lookup("p/gpt-5").is_some() && problems.borrow().is_none()
    })
    .await;
    workers.shutdown().await.unwrap();
    let value = cache.load().unwrap().unwrap();
    assert!(value.problem.is_none());
    assert_eq!(value.value.models[1].id, "gpt-5");
    assert_eq!(
        file.reload().unwrap().get("p").unwrap().models,
        ["gpt-5", "gpt-4"]
    );
    server.abort();
    let _ = server.await;
}

#[tokio::test(start_paused = true)]
async fn metadata_damage_never_blocks_config_or_postpones_repair() {
    for backup in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        setup(root);
        let path = root.join("v2/models.dev.json");
        if backup {
            fs::copy(&path, path.with_added_extension("bak")).unwrap();
        }
        let runtime = open(root);
        fs::write(&path, r#"{"api":false}"#).unwrap();
        // Even if the backup contains identical data, the scheduler needs
        // to learn that the primary must be repaired.
        assert!(runtime.poll().unwrap());
        assert_eq!(runtime.current().serial, 2);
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
        assert_eq!(runtime.current().settings.proxy, "direct");
        assert_eq!(open(root).current().settings.proxy, "direct");
        let inputs = Inputs::read(root, Timestamp::UNIX_EPOCH).unwrap();
        assert!(inputs.sources.problem.is_some());
        if backup {
            assert_eq!(inputs.sources.metadata.context("fresh"), 12345);
        } else {
            assert!(inputs.sources.metadata.lists("gpt-5.5"));
        }
        let (tcp, base) = listener().await;
        let server = serve(
            tcp,
            Router::new().route("/api", axum::routing::get(|| async { API })),
        );
        let workers = Workers::with_metadata(runtime.clone(), format!("{base}/api"));
        yield_now().await;
        step(5).await;
        drive_until("metadata repair", || runtime.current().serial > 3).await;
        workers.shutdown().await.unwrap();
        let saved = MetadataCache::new(&root.join("v2")).load().unwrap();
        assert!(saved.problem.is_none());
        assert_eq!(saved.metadata.context("fresh"), 12345);
        assert_eq!(saved.fetched, Some(Timestamp::UNIX_EPOCH + SECOND * 5));
        server.abort();
        let _ = server.await;
    }
}

#[derive(Default)]
struct Gate {
    seen: Mutex<Vec<String>>,
    release: Notify,
}
impl Gate {
    fn router(self: &Arc<Self>) -> Router {
        let gate = self.clone();
        Router::new().fallback(move |uri: axum::http::Uri| {
            let gate = gate.clone();
            async move {
                gate.seen.lock().unwrap().push(uri.path().to_string());
                if uri.path() == "/a/v1/models" {
                    gate.release.notified().await;
                }
                LIST
            }
        })
    }
}
#[tokio::test(start_paused = true)]
async fn a_slow_fetch_cannot_advance_the_baseline_past_a_concurrent_edit() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let (tcp, base) = listener().await;
    let file = setup(root);
    let a = file.insert(provider("a", &base)).unwrap();
    file.insert(provider("end", &base)).unwrap();
    let cache = LiveCache::new(&root.join("v2"), "a");
    cache
        .store(moepie_core::catalog::Live {
            fetched_at: Some((Timestamp::UNIX_EPOCH - SECOND * 600).to_string()),
            models: vec![Model {
                id: "gpt-4".into(),
                ..Default::default()
            }],
            ..Default::default()
        })
        .unwrap();
    let before = fs::read(cache.path()).unwrap();
    let runtime = open(root);
    let gate = Arc::new(Gate::default());
    let server = serve(tcp, gate.router());
    let workers = Workers::with_metadata(runtime.clone(), base);
    yield_now().await;
    step(30).await;
    wait_for("first request", || !gate.seen.lock().unwrap().is_empty()).await;
    file.update("a", &a.get("a").unwrap().revision(), |p| {
        p.name = "edited".into();
        Ok(())
    })
    .unwrap();
    gate.release.notify_one();
    drive_until("end of first beat", || {
        runtime.current().catalog.lookup("end/gpt-5").is_some()
    })
    .await;
    assert!(
        fs::read(cache.path()).unwrap() == before,
        "conflicting list became the baseline"
    );
    assert_eq!(runtime.current().providers.get("a").unwrap().name, "edited");
    gate.release.notify_one();
    step(601).await;
    drive_until("retry sees new model", || {
        runtime.current().catalog.lookup("a/gpt-5").is_some()
    })
    .await;
    workers.shutdown().await.unwrap();
    let after = file.reload().unwrap();
    let p = after.get("a").unwrap();
    assert_eq!(p.name, "edited");
    assert_eq!(p.models, ["gpt-5", "gpt-4"]);
    assert_eq!(cache.load().unwrap().unwrap().value.models[1].id, "gpt-5");
    server.abort();
    let _ = server.await;
}
#[tokio::test(start_paused = true)]
async fn stale_reply_cannot_apply_after_proxy_switch_or_a_newer_directory() {
    for change in [
        "proxy",
        "newer",
        "older",
        "rule",
        "stop",
        "disk-proxy",
        "disk-stop",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (tcp, base) = listener().await;
        let file = setup(root);
        let mut a = provider("a", &base);
        if change == "rule" {
            a.discovery.remove("autoInclude");
        }
        file.insert(a).unwrap();
        file.insert(provider("end", &base)).unwrap();
        let runtime = open(root);
        let gate = Arc::new(Gate::default());
        let server = serve(tcp, gate.router());
        let workers = Workers::with_metadata(runtime.clone(), base);
        yield_now().await;
        step(30).await;
        wait_for("first request", || !gate.seen.lock().unwrap().is_empty()).await;
        let cache = LiveCache::new(&root.join("v2"), "a");
        match change {
            "proxy" | "stop" | "disk-proxy" | "disk-stop" => {
                let gateway = GatewayFile::open(root).unwrap();
                let mut settings = GatewaySettings::default();
                if change.ends_with("stop") {
                    settings
                        .provider_off_until
                        .insert("a".into(), Timestamp::UNIX_EPOCH + SECOND * 100);
                } else {
                    settings.proxy = "direct".into();
                }
                gateway
                    .replace(&gateway.snapshot().revision(), settings)
                    .unwrap();
                if !change.starts_with("disk-") {
                    runtime.reload().unwrap();
                }
            }
            "rule" => {
                let rev = file.snapshot().get("a").unwrap().revision();
                file.update("a", &rev, |p| {
                    p.discovery
                        .insert("autoInclude".into(), to_raw_value(&["gpt-*"]).unwrap());
                    Ok(())
                })
                .unwrap();
            }
            _ => cache
                .store(moepie_core::catalog::Live {
                    fetched_at: Some(
                        (Timestamp::UNIX_EPOCH + SECOND * if change == "older" { 29 } else { 31 })
                            .to_string(),
                    ),
                    models: vec![Model {
                        id: change.into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                })
                .unwrap(),
        }
        gate.release.notify_one();
        drive_until("end marker", || {
            runtime.current().catalog.lookup("end/gpt-5").is_some()
        })
        .await;
        workers.shutdown().await.unwrap();
        server.abort();
        let _ = server.await;
        assert_eq!(
            file.reload().unwrap().get("a").unwrap().models,
            ["gpt-4"],
            "{change}"
        );
        if matches!(change, "older" | "newer") {
            assert_eq!(cache.load().unwrap().unwrap().value.models[0].id, change);
        } else {
            assert!(!cache.path().exists(), "{change}");
        }
    }
}

#[tokio::test(start_paused = true)]
async fn expired_deadline_rejects_an_answer_before_the_watcher_publishes() {
    struct Manual(AtomicUsize);
    impl Clock for Manual {
        fn now(&self) -> Timestamp {
            Timestamp::UNIX_EPOCH + SECOND * self.0.load(Ordering::SeqCst) as u32
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let (tcp, base) = listener().await;
    let file = setup(root);
    for id in ["a", "other", "end"] {
        file.insert(provider(id, &base)).unwrap();
    }
    let gateway = GatewayFile::open(root).unwrap();
    let mut settings = GatewaySettings::default();
    settings
        .provider_off_until
        .insert("other".into(), Timestamp::UNIX_EPOCH + SECOND * 10);
    gateway
        .replace(&gateway.snapshot().revision(), settings)
        .unwrap();
    let clock = Arc::new(Manual(AtomicUsize::new(0)));
    let runtime = Arc::new(Runtime::open(root, clock.clone()).unwrap());
    let gate = Arc::new(Gate::default());
    let server = serve(tcp, gate.router());
    let workers = Workers::with_metadata(runtime.clone(), base);
    yield_now().await;
    step(30).await;
    wait_for("first request", || !gate.seen.lock().unwrap().is_empty()).await;
    assert_eq!(
        runtime.pin().deadline(),
        Some(Timestamp::UNIX_EPOCH + SECOND * 10)
    );
    clock.0.store(10, Ordering::SeqCst);
    gate.release.notify_one();
    // A second marker request proves that the response was processed before shutdown.
    wait_for("second request", || gate.seen.lock().unwrap().len() >= 2).await;
    workers.shutdown().await.unwrap();
    assert_eq!(file.reload().unwrap().get("a").unwrap().models, ["gpt-4"]);
    assert!(!LiveCache::new(&root.join("v2"), "a").path().exists());
    server.abort();
    let _ = server.await;
}

#[tokio::test(start_paused = true)]
async fn shutdown_while_opening_provider_store_does_not_apply_list_changes() {
    use super::stop::Pause;
    use std::sync::mpsc;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let (tcp, base) = listener().await;
    let file = setup(root);
    file.insert(provider("a", &base)).unwrap();
    let path = root.join("v2/providers.json");
    let before = fs::read(&path).unwrap();
    let clock = Arc::new(Pause {
        owner: std::thread::current().id(),
        gate: Mutex::new(None),
    });
    let runtime = Arc::new(Runtime::open(root, clock.clone()).unwrap());
    let gate = Arc::new(Gate::default());
    let server = serve(tcp, gate.router());
    let workers = Workers::with_metadata(runtime.clone(), base);
    yield_now().await;
    step(5).await;
    step(25).await;
    wait_for("slow request", || !gate.seen.lock().unwrap().is_empty()).await;
    let (enter, entered) = mpsc::channel();
    let (resume, wait) = mpsc::channel();
    *clock.gate.lock().unwrap() = Some((enter, wait));
    gate.release.notify_one();
    let cache = LiveCache::new(&root.join("v2"), "a");
    wait_for("pre-commit check", || entered.try_recv().is_ok()).await;
    let shutdown = workers.shutdown();
    tokio::pin!(shutdown);
    assert!(futures_util::poll!(&mut shutdown).is_pending());
    resume.send(()).unwrap();
    shutdown.await.unwrap();
    assert!(!cache.path().exists());
    assert!(
        fs::read(&path).unwrap() == before,
        "provider changed during shutdown"
    );
    server.abort();
    let _ = server.await;
}
#[tokio::test(start_paused = true)]
async fn each_list_request_observes_current_enablement_and_endpoint() {
    for watcher_retry in [false, true] {
        edit_during_listing(watcher_retry).await;
    }
}

async fn put_watcher_in_backoff(root: &Path, workers: &Workers) {
    let path = GatewayFile::path(root);
    let saved = fs::read(&path).unwrap();
    let problems = workers.problems();
    // A watcher may already be backing off from a transient read when the
    // test injects its missing file. Force that ordering on every platform.
    fs::write(&path, b"{").unwrap();
    workers.changed();
    step(1).await; // ends a backoff that is already running
    crawl_until("watcher parse error", || {
        problems
            .borrow()
            .as_deref()
            .is_some_and(|s| s.contains("invalid gateway settings"))
    })
    .await;
    fs::remove_file(&path).unwrap();
    workers.changed();
    // The failed read backs off for a second of the clock, which stands still.
    let waited = std::time::Instant::now();
    while waited.elapsed() < Duration::from_millis(200) {
        assert!(
            problems
                .borrow()
                .as_deref()
                .is_some_and(|s| s.contains("invalid gateway settings")),
            "read again without backing off"
        );
        yield_now().await;
    }
    step(1).await;
    crawl_until("watcher retry", || {
        problems
            .borrow()
            .as_deref()
            .is_some_and(|s| s.contains("missing"))
    })
    .await;
    moepie_core::fs_store::write_atomic(&path, &saved, moepie_core::fs_store::Access::Private)
        .unwrap();
}

async fn edit_during_listing(watcher_retry: bool) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let (tcp, base) = listener().await;
    let file = setup(root);
    for id in ["a", "b", "c", "d", "end"] {
        file.insert(provider(id, &base)).unwrap();
    }
    let runtime = open(root);
    let gate = Arc::new(Gate::default());
    let end = gate.clone();
    let app = gate.router().route(
        "/end/v1/models",
        axum::routing::get(move || async move {
            end.seen.lock().unwrap().push("/end/v1/models".into());
            end.release.notified().await;
            LIST
        }),
    );
    let server = serve(tcp, app);
    let workers = Workers::with_metadata(runtime.clone(), base.clone());
    yield_now().await;
    step(30).await;
    wait_for("slow request", || !gate.seen.lock().unwrap().is_empty()).await;
    let initial = file.snapshot();
    let rev = |id| initial.get(id).unwrap().revision();
    file.update("b", &rev("b"), |p| {
        p.enabled = false;
        Ok(())
    })
    .unwrap();
    file.delete("c", &rev("c")).unwrap();
    file.update("d", &rev("d"), |p| {
        p.endpoints.chat = Some(format!("{base}/new/v1"));
        Ok(())
    })
    .unwrap();
    runtime.reload().unwrap();
    gate.release.notify_one();
    wait_for("end request", || gate.seen.lock().unwrap().len() == 3).await;
    if watcher_retry {
        // Restore the file before allowing the final save.
        put_watcher_in_backoff(root, &workers).await;
    }
    // Replace the generation during the final fetch, without changing end.
    let before = runtime.current().serial;
    let revision = file.snapshot().get("b").unwrap().revision();
    file.update("b", &revision, |p| {
        p.name = "edited".into();
        Ok(())
    })
    .unwrap();
    runtime.reload().unwrap();
    assert!(runtime.current().serial > before);
    gate.release.notify_one();
    let cache = LiveCache::new(&root.join("v2"), "end");
    wait_for("end cache", || cache.path().exists()).await;
    assert_eq!(
        cache.load().unwrap().unwrap().value.timestamp(),
        Some(Timestamp::UNIX_EPOCH + SECOND * 30)
    );
    if watcher_retry {
        assert!(runtime.current().catalog.lookup("end/gpt-5").is_none());
    }
    drive_until("end of beat", || {
        runtime.current().catalog.lookup("end/gpt-5").is_some()
    })
    .await;
    assert_eq!(
        file.reload().unwrap().get("end").unwrap().models,
        ["gpt-5", "gpt-4"]
    );
    workers.shutdown().await.unwrap();
    assert_eq!(
        *gate.seen.lock().unwrap(),
        ["/a/v1/models", "/new/v1/models", "/end/v1/models"]
    );
    server.abort();
    let _ = server.await;
}
