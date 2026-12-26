use super::*;
#[path = "repairs.rs"]
mod repairs;

fn cache(root: &Path, id: &str) -> LiveCache {
    LiveCache::new(&root.join("v2"), id)
}
fn change_settings(root: &Path, settings: GatewaySettings) {
    let gateway = GatewayFile::open(root).unwrap();
    gateway
        .replace(&gateway.snapshot().revision(), settings)
        .unwrap();
}
async fn next_beat(seconds: u32, started: impl Fn() -> bool) {
    step(seconds).await;
    drive_until("next request", started).await;
}

#[tokio::test(start_paused = true)]
async fn a_late_beat_and_its_response_both_make_progress() {
    let start = Instant::now();
    next_beat(65, || start.elapsed() >= SECOND * 115).await;
    let request = Instant::now();
    drive_until("delayed response", || request.elapsed() >= SECOND * 3).await;
    assert_eq!(start.elapsed(), SECOND * 118);
}

async fn finish(server: tokio::task::JoinHandle<()>, workers: Workers) {
    workers.shutdown().await.unwrap();
    server.abort();
    let _ = server.await;
}

#[tokio::test(start_paused = true)]
async fn isolated_row_preserves_bytes_and_all_healthy_listings_refresh() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let (tcp, base) = listener().await;
    let file = setup(root);
    let mut manual = provider("manual", &base);
    manual.discovery.remove("autoInclude");
    file.insert(manual).unwrap();
    file.insert(provider("auto", &base)).unwrap();
    let path = root.join("v2/providers.json");
    let doc: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let original = format!(
        r#"{{"version":1,"providers":[{}, {{ "id" : "incomplete" }}, {}]}}"#,
        doc["providers"][0], doc["providers"][1]
    );
    fs::write(&path, &original).unwrap();
    let stamp = fs::metadata(&path).unwrap().modified().unwrap();
    let runtime = open(root);
    assert_eq!(runtime.pin().skipped, [1]);
    let gate = Arc::new(Gate::default());
    let server = serve(tcp, gate.router());
    let workers = Workers::with_metadata(runtime.clone(), base);
    let problems = workers.problems();
    yield_now().await;
    for (seconds, requests) in [(30, 2), (601, 4)] {
        if requests == 2 {
            step(seconds).await;
        } else {
            next_beat(seconds, || gate.seen.lock().unwrap().len() >= 3).await;
        }
        drive_until("healthy cache update", || {
            runtime.current().serial > requests
        })
        .await;
        let saved = cache(root, "auto").load().unwrap().unwrap();
        assert_eq!(saved.value.models[1].id, "gpt-5");
        let minimum = if requests == 2 { 30 } else { 631 };
        assert!(saved.value.timestamp().unwrap() >= Timestamp::UNIX_EPOCH + SECOND * minimum);
        assert_eq!(
            cache(root, "manual").load().unwrap().unwrap().value.models[1].id,
            "gpt-5"
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), stamp);
        assert!(!path.with_added_extension("bad-2").exists());
        drive_until("skipped provider changes", || {
            problems
                .borrow()
                .as_deref()
                .is_some_and(|s| s.contains("invalid provider rows"))
        })
        .await;
        assert!(
            problems
                .borrow()
                .as_deref()
                .unwrap()
                .contains("not automatically added")
        );
    }
    assert_eq!(gate.seen.lock().unwrap().len(), 4);
    fs::write(&path, serde_json::to_vec(&doc).unwrap()).unwrap();
    workers.changed();
    drive_until("healthy providers", || {
        runtime.pin().skipped.is_empty() && problems.borrow().is_none()
    })
    .await;
    finish(server, workers).await;
}

/// Beside an unreadable row the listing is saved without opening the file, so
/// only the reloaded frame can tell that the provider was edited meanwhile.
#[tokio::test(start_paused = true)]
async fn a_listing_is_dropped_when_its_row_changed_beside_an_isolated_one() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let (tcp, base) = listener().await;
    let file = setup(root);
    file.insert(provider("a", &base)).unwrap();
    file.insert(provider("end", &base)).unwrap();
    let path = root.join("v2/providers.json");
    let mut doc: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let rows = doc["providers"].as_array_mut().unwrap();
    rows.push(serde_json::json!({"id":"incomplete"}));
    fs::write(&path, doc.to_string()).unwrap();
    let runtime = open(root);
    assert_eq!(runtime.pin().skipped, [2]);
    let gate = Arc::new(Gate::default());
    let server = serve(tcp, gate.router());
    let workers = Workers::with_metadata(runtime.clone(), base);
    yield_now().await;
    step(30).await;
    wait_for("fetch", || !gate.seen.lock().unwrap().is_empty()).await;
    doc["providers"][0]["name"] = "edited".into();
    fs::write(&path, doc.to_string()).unwrap();
    gate.release.notify_one();
    wait_for("the next listing", || cache(root, "end").path().exists()).await;
    finish(server, workers).await;
    assert!(!cache(root, "a").path().exists());
}

#[tokio::test(start_paused = true)]
async fn auto_include_uses_the_latest_published_alias() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let (tcp, base) = listener().await;
    let file = setup(root);
    file.insert(provider("a", &base)).unwrap();
    let runtime = open(root);
    let gate = Arc::new(Gate::default());
    let server = serve(tcp, gate.router());
    let workers = Workers::with_metadata(runtime.clone(), base);
    yield_now().await;
    step(30).await;
    wait_for("fetch", || !gate.seen.lock().unwrap().is_empty()).await;
    let mut settings = GatewaySettings::default();
    settings
        .preferences
        .model_ids
        .insert("a/gpt-local".into(), "gpt-5".into());
    change_settings(root, settings);
    runtime.reload().unwrap();
    gate.release.notify_one();
    wait_for("listing", || cache(root, "a").path().exists()).await;
    finish(server, workers).await;
    assert_eq!(
        file.reload().unwrap().get("a").unwrap().models,
        ["gpt-local", "gpt-4"]
    );
}

#[tokio::test(start_paused = true)]
async fn shutdown_during_metadata_commit_check_leaves_the_file_alone() {
    use super::super::stop::Pause;
    use std::sync::mpsc;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let (tcp, base) = listener().await;
    let clock = Arc::new(Pause {
        owner: std::thread::current().id(),
        gate: Mutex::new(None),
    });
    let runtime = Arc::new(Runtime::create(root, Default::default(), clock.clone()).unwrap());
    let gate = Arc::new(Gate::default());
    let g = gate.clone();
    let server = serve(
        tcp,
        Router::new().fallback(move || async move {
            g.seen.lock().unwrap().push("api".into());
            g.release.notified().await;
            API
        }),
    );
    let workers = Workers::with_metadata(runtime, format!("{base}/api"));
    yield_now().await;
    step(5).await;
    wait_for("download", || !gate.seen.lock().unwrap().is_empty()).await;
    let (enter, entered) = mpsc::channel();
    let (resume, wait) = mpsc::channel();
    *clock.gate.lock().unwrap() = Some((enter, wait));
    gate.release.notify_one();
    let path = root.join("v2/models.dev.json");
    wait_for("pre-commit", || entered.try_recv().is_ok() || path.exists()).await;
    let shutdown = workers.shutdown();
    tokio::pin!(shutdown);
    if futures_util::poll!(&mut shutdown).is_pending() {
        let _ = resume.send(());
        shutdown.await.unwrap();
    }
    server.abort();
    let _ = server.await;
    assert!(!path.exists());
}

#[tokio::test(start_paused = true)]
async fn metadata_rechecks_disk_proxy_after_download() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let (tcp, base) = listener().await;
    Inputs::initialize(root, Default::default()).unwrap();
    let runtime = open(root);
    let gate = Arc::new(Gate::default());
    let g = gate.clone();
    let server = serve(
        tcp,
        Router::new().fallback(move || async move {
            g.seen.lock().unwrap().push("api".into());
            g.release.notified().await;
            API
        }),
    );
    let workers = Workers::with_metadata(runtime.clone(), format!("{base}/api"));
    yield_now().await;
    step(5).await;
    wait_for("download", || !gate.seen.lock().unwrap().is_empty()).await;
    change_settings(
        root,
        GatewaySettings {
            proxy: "direct".into(),
            ..Default::default()
        },
    );
    gate.release.notify_one();
    let path = root.join("v2/models.dev.json");
    wait_for("commit check", || {
        path.exists() || runtime.current().settings.proxy == "direct"
    })
    .await;
    finish(server, workers).await;
    assert!(!path.exists());
    assert_eq!(runtime.current().settings.proxy, "direct");
}

#[tokio::test(start_paused = true)]
async fn metadata_damage_and_write_failures_are_reported_until_repaired() {
    for damage in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (tcp, base) = listener().await;
        Inputs::initialize(root, Default::default()).unwrap();
        let path = root.join("v2/models.dev.json");
        let backup = path.with_added_extension("bak");
        if damage {
            fs::write(&path, "{secret-marker").unwrap();
        } else {
            fs::create_dir(&backup).unwrap();
        }
        let runtime = open(root);
        let server = serve(tcp, Router::new().fallback(|| async { API }));
        let workers =
            Workers::with_metadata(runtime.clone(), format!("{base}/api?token=secret-marker"));
        let problems = workers.problems();
        yield_now().await;
        if !damage {
            step(5).await;
        }
        wait_for("metadata problem", || problems.borrow().is_some()).await;
        let message = problems.borrow().clone().unwrap();
        assert!(message.contains("metadata"));
        assert!(!message.contains("secret-marker") && !message.contains("://"));
        if damage {
            step(5).await;
        } else {
            assert!(!path.exists());
            fs::remove_dir(&backup).unwrap();
            step(121).await;
        }
        // Both branches have already advanced to the scheduled request. Its
        // write wakes the watcher. Advancing again while the blocking read
        // runs would also start periodic forced reloads of the damaged file.
        wait_for("successful metadata repair", || {
            runtime.current().serial > 1 && problems.borrow().is_none()
        })
        .await;
        finish(server, workers).await;
        let saved = MetadataCache::new(&root.join("v2")).load().unwrap();
        assert_eq!(saved.metadata.context("fresh"), 12345);
    }
}

#[tokio::test(start_paused = true)]
async fn failed_cache_writes_do_not_restore_deleted_models() {
    for obstacle in ["live", "backup"] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (tcp, base) = listener().await;
        let file = setup(root);
        file.insert(provider("p", &base)).unwrap();
        file.insert(provider("end", &base)).unwrap();
        let listing = cache(root, "p");
        let parent = root.join("v2/live");
        let backup = listing.path().with_added_extension("bak");
        if obstacle == "live" {
            fs::write(&parent, "blocked").unwrap();
        } else {
            fs::create_dir_all(&backup).unwrap();
        }
        let runtime = open(root);
        let gate = Arc::new(Gate::default());
        let server = serve(tcp, gate.router());
        let workers = Workers::with_metadata(runtime.clone(), base);
        let problems = workers.problems();
        yield_now().await;
        step(30).await;
        wait_for("second provider", || gate.seen.lock().unwrap().len() == 2).await;
        assert_eq!(
            file.reload().unwrap().get("p").unwrap().models,
            ["gpt-4"],
            "{obstacle}"
        );
        wait_for("write problem", || {
            problems
                .borrow()
                .as_deref()
                .is_some_and(|s| s.contains("listing"))
        })
        .await;
        assert!(!problems.borrow().as_ref().unwrap().contains("://"));
        if obstacle == "live" {
            fs::remove_file(parent).unwrap();
        } else {
            fs::remove_dir(backup).unwrap();
        }
        next_beat(601, || gate.seen.lock().unwrap().len() > 2).await;
        drive_until("cache writable", || {
            runtime.current().catalog.lookup("p/gpt-5").is_some() && problems.borrow().is_none()
        })
        .await;
        assert_eq!(
            file.reload().unwrap().get("p").unwrap().models,
            ["gpt-5", "gpt-4"]
        );
        finish(server, workers).await;
    }
}

#[tokio::test(start_paused = true)]
async fn fresh_backup_triggers_early_repair_with_bounded_retry() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let (tcp, base) = listener().await;
    let file = setup(root);
    let mut p = provider("p", &base);
    p.discovery
        .insert("refreshEvery".into(), to_raw_value("24h").unwrap());
    file.insert(p).unwrap();
    file.insert(provider("end", &base)).unwrap();
    let listing = cache(root, "p");
    listing
        .store(moepie_core::catalog::Live {
            fetched_at: Some(Timestamp::UNIX_EPOCH.to_string()),
            models: vec![Model {
                id: "gpt-4".into(),
                ..Default::default()
            }],
            ..Default::default()
        })
        .unwrap();
    fs::write(listing.path(), "{").unwrap();
    let runtime = open(root);
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let server = serve(
        tcp,
        Router::new().fallback(move |uri: axum::http::Uri| {
            let count = count.clone();
            async move {
                if uri.path() == "/p/v1/models" && count.fetch_add(1, Ordering::SeqCst) == 0 {
                    (StatusCode::SERVICE_UNAVAILABLE, "failed")
                } else {
                    (StatusCode::OK, LIST)
                }
            }
        }),
    );
    let workers = Workers::with_metadata(runtime.clone(), base);
    let problems = workers.problems();
    yield_now().await;
    step(30).await;
    drive_until("first beat", || {
        runtime.current().catalog.lookup("end/gpt-5").is_some()
    })
    .await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(
        problems
            .borrow()
            .as_deref()
            .is_some_and(|v| v.contains("listing"))
    );
    let earliest = runtime
        .current()
        .catalog
        .listing("end")
        .unwrap()
        .fetched_at
        .unwrap()
        + SECOND * 601;
    step(601).await;
    drive_until("next beat", || {
        runtime.current().catalog.listing("end").unwrap().fetched_at >= Some(earliest)
    })
    .await;
    let end = cache(root, "end").load().unwrap().unwrap();
    let at = end.value.timestamp().unwrap();
    assert!((earliest..Timestamp::UNIX_EPOCH + SECOND * 930).contains(&at));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    step(300).await;
    drive_until("repaired primary", || problems.borrow().is_none()).await;
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    let repaired = listing.load().unwrap().unwrap();
    assert!(repaired.problem.is_none());
    assert_eq!(repaired.value.models[1].id, "gpt-5");
    finish(server, workers).await;
}
