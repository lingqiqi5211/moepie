use super::*;
use moepie_core::catalog::Live as Directory;

fn listing(at: Timestamp) -> Directory {
    Directory {
        fetched_at: Some(at.to_string()),
        models: vec![Model {
            id: "gpt-4".into(),
            context: 4096,
            ..Default::default()
        }],
        ..Default::default()
    }
}

#[tokio::test(start_paused = true)]
async fn a_failed_listing_save_survives_backoff_until_disabled_or_repaired() {
    for change in ["disabled", "stopped", "off", "empty", "external"] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (tcp, base) = listener().await;
        let file = setup(root);
        let initial = file.insert(provider("p", &base)).unwrap();
        file.insert(provider("end", &base)).unwrap();
        let cache = cache(root, "p");
        cache
            .store(listing(Timestamp::UNIX_EPOCH - SECOND * 601))
            .unwrap();
        let backup = cache.path().with_added_extension("bak");
        fs::remove_file(&backup).unwrap();
        fs::create_dir(&backup).unwrap();
        let runtime = open(root);
        let gate = Arc::new(Gate::default());
        let server = serve(tcp, gate.router());
        let workers = Workers::with_metadata(runtime.clone(), base.clone());
        let problems = workers.problems();
        yield_now().await;
        step(30).await;
        drive_until("first beat", || {
            runtime.current().catalog.lookup("end/gpt-5").is_some()
        })
        .await;
        fs::remove_dir(&backup).unwrap();
        if change == "external" {
            // A different but still stale directory is no evidence of repair.
            cache
                .store(listing(Timestamp::UNIX_EPOCH - SECOND * 600))
                .unwrap();
        }
        file.insert(provider("marker", &base)).unwrap();
        runtime.reload().unwrap();
        next_beat(65, || gate.seen.lock().unwrap().len() == 3).await;
        drive_until("backoff beat", || {
            runtime.current().catalog.lookup("marker/gpt-5").is_some()
        })
        .await;
        assert_eq!(
            problems.borrow().as_deref(),
            Some("cannot read or save provider listing")
        );
        match change {
            "external" => cache
                .store(listing(Timestamp::UNIX_EPOCH + SECOND * 90))
                .unwrap(),
            "stopped" => {
                let mut settings = GatewaySettings::default();
                settings
                    .provider_off_until
                    .insert("p".into(), Timestamp::UNIX_EPOCH + SECOND * 999);
                change_settings(root, settings);
            }
            _ => {
                file.update("p", &initial.get("p").unwrap().revision(), |p| {
                    if change == "disabled" {
                        p.enabled = false;
                    } else {
                        let interval = if change == "empty" { "" } else { "off" };
                        p.discovery
                            .insert("refreshEvery".into(), to_raw_value(interval).unwrap());
                    }
                    Ok(())
                })
                .unwrap();
            }
        }
        file.insert(provider("last", &base)).unwrap();
        runtime.reload().unwrap();
        next_beat(65, || gate.seen.lock().unwrap().len() == 4).await;
        drive_until("last beat", || {
            runtime.current().catalog.lookup("last/gpt-5").is_some()
        })
        .await;
        finish(server, workers).await;
        assert_eq!(*problems.borrow(), None, "{change}");
        assert_eq!(
            *gate.seen.lock().unwrap(),
            [
                "/p/v1/models",
                "/end/v1/models",
                "/marker/v1/models",
                "/last/v1/models"
            ]
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_new_metadata_file_clears_the_save_error_before_retry() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let (tcp, base) = listener().await;
    let file = setup(root);
    let path = root.join("v2/models.dev.json");
    let backup = path.with_added_extension("bak");
    fs::write(
        &path,
        format!(r#"{{"fetched":"1969-12-29T00:00:00Z","api":{API}}}"#),
    )
    .unwrap();
    fs::create_dir(&backup).unwrap();
    let runtime = open(root);
    let server = serve(tcp, Router::new().fallback(|| async { API }));
    let workers = Workers::with_metadata(runtime.clone(), format!("{base}/api"));
    let problems = workers.problems();
    yield_now().await;
    step(5).await;
    wait_for("metadata save", || problems.borrow().is_some()).await;
    fs::remove_dir(backup).unwrap();
    file.insert(provider("marker", &base)).unwrap();
    workers.changed();
    wait_for("unchanged metadata", || runtime.current().serial == 2).await;
    assert_eq!(
        problems.borrow().as_deref(),
        Some("cannot read or save model metadata")
    );
    fs::write(
        &path,
        format!(r#"{{"fetched":"1969-12-30T00:00:00Z","api":{API}}}"#),
    )
    .unwrap();
    workers.changed();
    wait_for("still stale metadata", || runtime.current().serial == 3).await;
    // Publication precedes the report update. A second pass through the same
    // watcher guarantees the stale file's report has already been processed.
    file.insert(provider("after-stale", &base)).unwrap();
    workers.changed();
    wait_for("stale report processed", || runtime.current().serial == 4).await;
    assert_eq!(
        problems.borrow().as_deref(),
        Some("cannot read or save model metadata")
    );
    fs::write(
        &path,
        format!(r#"{{"fetched":"1970-01-01T00:00:04Z","api":{API}}}"#),
    )
    .unwrap();
    workers.changed();
    wait_for("external metadata", || runtime.current().serial == 5).await;
    finish(server, workers).await;
    assert_eq!(*problems.borrow(), None);
}

#[tokio::test(start_paused = true)]
async fn blocked_provider_backup_reports_the_missed_addition_without_rewinding() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let (tcp, base) = listener().await;
    let file = setup(root);
    let mut p = provider("p", &base);
    p.discovery
        .insert("refreshEvery".into(), to_raw_value("24h").unwrap());
    file.insert(p).unwrap();
    let mut end = provider("end", &base);
    end.discovery.remove("autoInclude");
    file.insert(end).unwrap();
    let backup = root.join("v2/providers.json.bak");
    fs::remove_file(&backup).unwrap();
    fs::create_dir(&backup).unwrap();
    let runtime = open(root);
    let gate = Arc::new(Gate::default());
    let server = serve(tcp, gate.router());
    let workers = Workers::with_metadata(runtime.clone(), base);
    let problems = workers.problems();
    yield_now().await;
    step(30).await;
    drive_until("both caches", || {
        runtime
            .current()
            .catalog
            .listing("end")
            .unwrap()
            .fetched_at
            .is_some()
    })
    .await;
    assert_eq!(
        cache(root, "p").load().unwrap().unwrap().value.models[1].id,
        "gpt-5"
    );
    assert_eq!(file.reload().unwrap().get("p").unwrap().models, ["gpt-4"]);
    assert_eq!(
        problems.borrow().as_deref(),
        Some("cannot save provider settings, new models were not automatically added")
    );
    let path = root.join("v2/providers.json");
    let stamp = fs::metadata(&path).unwrap().modified().unwrap();
    // The new cache written by the failed pair is not an external repair.
    next_beat(601, || gate.seen.lock().unwrap().len() == 3).await;
    assert_eq!(
        problems.borrow().as_deref(),
        Some("cannot save provider settings, new models were not automatically added")
    );
    fs::remove_dir(&backup).unwrap();
    next_beat(601, || gate.seen.lock().unwrap().len() == 4).await;
    finish(server, workers).await;
    assert_eq!(
        *gate.seen.lock().unwrap(),
        [
            "/p/v1/models",
            "/end/v1/models",
            "/end/v1/models",
            "/end/v1/models"
        ]
    );
    assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), stamp);
    assert!(!backup.exists());
    assert_eq!(file.reload().unwrap().get("p").unwrap().models, ["gpt-4"]);
    assert_eq!(*problems.borrow(), None);
}

#[tokio::test(start_paused = true)]
async fn account_and_decision_listings_restore_exact_backup_without_fetching() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let (tcp, base) = listener().await;
    let file = setup(root);
    let mut account = ProviderSettings::new("account");
    account.account_only = true;
    file.insert(account).unwrap();
    let mut decision = ProviderSettings::new("decision");
    decision.decide = Some(format!("{base}/decision/v1"));
    file.insert(decision).unwrap();
    file.insert(provider("end", &base)).unwrap();
    let mut bytes = serde_json::to_vec(&listing(Timestamp::UNIX_EPOCH)).unwrap();
    bytes.extend_from_slice(b"  \n");
    let caches = [cache(root, "account"), cache(root, "decision")];
    fs::create_dir_all(root.join("v2/live")).unwrap();
    for item in &caches {
        fs::write(item.path(), "{").unwrap();
        fs::write(item.path().with_added_extension("bak"), &bytes).unwrap();
    }
    let runtime = open(root);
    let gate = Arc::new(Gate::default());
    let server = serve(tcp, gate.router());
    let workers = Workers::with_metadata(runtime.clone(), base);
    let problems = workers.problems();
    assert_eq!(
        problems.borrow().as_deref(),
        Some("cannot read or save provider listing")
    );
    yield_now().await;
    step(15).await;
    // An ordinary initial beat cannot use damage as a reason to fetch.
    next_beat(15, || !gate.seen.lock().unwrap().is_empty()).await;
    drive_until("regular provider", || {
        runtime.current().catalog.lookup("end/gpt-5").is_some()
    })
    .await;
    finish(server, workers).await;
    assert_eq!(*gate.seen.lock().unwrap(), ["/end/v1/models"]);
    for item in caches {
        assert_eq!(fs::read(item.path()).unwrap(), bytes);
        assert_eq!(
            fs::read(item.path().with_added_extension("bak")).unwrap(),
            bytes
        );
        assert!(item.load().unwrap().unwrap().problem.is_none());
    }
    assert_eq!(*problems.borrow(), None);
}
