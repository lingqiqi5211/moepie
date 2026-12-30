use super::{commit::commit_pair, *};
use moepie_core::providers::ProviderSet;

#[test]
fn a_committed_provider_keeps_its_listing_during_shutdown() {
    use moepie_core::{
        catalog::{Live, Model},
        gateway_settings::Inputs,
    };
    let root = std::env::temp_dir().join(format!("live-pair-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    Inputs::initialize(&root, Default::default()).unwrap();
    let path = root.join("v2/providers.json");
    let file = ProviderFile::open(&path).unwrap();
    let mut p = ProviderSettings::new("p");
    p.endpoints.chat = Some("http://127.0.0.1/v1".into());
    let set = file.insert(p).unwrap();
    let cache = LiveCache::new(&root.join("v2"), "p");
    let (sender, stop) = watch::channel(());
    let live = Live {
        fetched_at: Some(Timestamp::UNIX_EPOCH.to_string()),
        models: vec![Model {
            id: "added".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let result = commit_pair(
        &stop,
        || {
            cache.store(live)?;
            assert_eq!(cache.load().unwrap().unwrap().value.models[0].id, "added");
            assert!(file.reload().unwrap().get("p").unwrap().models.is_empty());
            drop(sender);
            Ok(())
        },
        || {
            assert!(stopping(&stop));
            file.update("p", &set.get("p").unwrap().revision(), |row| {
                row.models.push("added".into());
                Ok(())
            })
            .unwrap();
            Ok(())
        },
    );
    let saved = cache.load().unwrap();
    let providers = file.reload().unwrap();
    std::fs::remove_dir_all(root).unwrap();
    assert_eq!(providers.get("p").unwrap().models, ["added"]);
    assert_eq!(result, Ok(()));
    assert_eq!(saved.unwrap().value.models[0].id, "added");
    assert_eq!(
        commit_pair(
            &stop,
            || panic!("already stopped"),
            || panic!("already stopped")
        ),
        Err(ListError::Fetch(FetchError::Conflict))
    );
}

fn failure_ids(errors: &HashMap<String, FailedSave>) -> std::collections::BTreeSet<&str> {
    errors.keys().map(String::as_str).collect()
}

#[tokio::test]
async fn disabled_rows_never_allocate_a_schedule() {
    use moepie_core::{clock::SystemClock, gateway_settings::Inputs};
    let root = std::env::temp_dir().join(format!("live-beat-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    Inputs::initialize(&root, Default::default()).unwrap();
    let file = ProviderFile::open(&root.join("v2/providers.json")).unwrap();
    for (id, enabled) in [("disabled", false), ("enabled", true)] {
        let mut provider = ProviderSettings::new(id);
        provider.enabled = enabled;
        provider.discovery.insert(
            "refreshEvery".into(),
            serde_json::value::to_raw_value("10m").unwrap(),
        );
        provider.endpoints.chat = Some("http://127.0.0.1/v1".into());
        file.insert(provider).unwrap();
    }
    for id in ["account", "disabled-account"] {
        let mut account = ProviderSettings::new(id);
        account.account_only = true;
        account.enabled = id == "account";
        account.discovery.insert(
            "refreshEvery".into(),
            serde_json::value::to_raw_value("10m").unwrap(),
        );
        assert_eq!(Schedule::interval(&account, Timestamp::UNIX_EPOCH), None);
        file.insert(account).unwrap();
    }
    let backup = root.join("v2/providers.json.bak");
    std::fs::remove_file(&backup).unwrap();
    std::fs::create_dir(backup).unwrap();
    let runtime = Runtime::open(&root, Arc::new(SystemClock)).unwrap();
    let (_sender, mut stop) = watch::channel(());
    let lists = spawn_blocking(move || {
        let mut lists = Lists {
            regular: Some(Instant::now() + LIST_CHECK),
            ..Default::default()
        };
        let report = Reports::default();
        lists.beat(&runtime, &mut stop, &Notify::new(), &report);
        report.update(&runtime, |errors| {
            for id in [
                "deleted",
                "enabled",
                "disabled",
                "account",
                "disabled-account",
            ] {
                errors
                    .listings
                    .insert(id.into(), FailedSave { previous: None });
                errors
                    .providers
                    .insert(id.into(), FailedSave { previous: None });
            }
        });
        lists.beat(&runtime, &mut stop, &Notify::new(), &report);
        let errors = report.failures.lock().unwrap();
        assert_eq!(failure_ids(&errors.listings), ["enabled"].into());
        assert_eq!(failure_ids(&errors.providers), ["enabled"].into());
        lists
    })
    .await
    .unwrap();
    std::fs::remove_dir_all(root).unwrap();
    assert_eq!(lists.schedules.len(), 2);
    assert!(lists.schedules.contains_key("account"));
    assert!(lists.schedules.contains_key("enabled"));
    assert!(!lists.schedules.contains_key("disabled"));
}

#[tokio::test]
async fn non_proxy_google_seats_do_not_consume_the_initial_listing_attempt() {
    use moepie_core::{
        accounts::{Store, antigravity},
        gateway_settings::Inputs,
    };
    struct Fixed;
    impl Clock for Fixed {
        fn now(&self) -> Timestamp {
            Timestamp::UNIX_EPOCH + SECOND * 100_000
        }
    }
    for mode in ["acp", "switch"] {
        let root = std::env::temp_dir().join(format!("live-google-{mode}-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        Inputs::initialize(&root, Default::default()).unwrap();
        let file = ProviderFile::open(&root.join("v2/providers.json")).unwrap();
        let mut provider = antigravity::provider();
        provider.accounts.insert(
            "defaultMode".into(),
            serde_json::value::to_raw_value(mode).unwrap(),
        );
        file.insert(provider.clone()).unwrap();
        std::fs::write(root.join("logins.json"), br#"[{"id":"fixture","user":"seat@example.invalid","on":true,"agent":"antigravity","auth":{"access_token":"local-fixture","refresh_token":"local-refresh","expiry_date":1}}]"#).unwrap();
        let runtime = Runtime::open(&root, Arc::new(Fixed)).unwrap();
        let frame = runtime.pin();
        let now = runtime.clock.now();
        let accounts = frame
            .accounts
            .as_ref()
            .unwrap()
            .snapshot(&frame.generation.local_inputs, now)
            .unwrap();
        assert!(accounts.accounts["antigravity"][0].login.enabled());
        let (_sender, mut stop) = watch::channel(());
        let mut lists = spawn_blocking(move || {
            let mut lists = Lists::default();
            lists.beat(&runtime, &mut stop, &Notify::new(), &Reports::default());
            lists
        })
        .await
        .unwrap();
        std::fs::remove_dir_all(root).unwrap();
        assert!(
            lists
                .schedules
                .get_mut("antigravity")
                .unwrap()
                .initial_due(&provider, None, true, now),
            "{mode} consumed the first proxy listing"
        );
    }
}

fn failing_store(root: &std::path::Path, now: Timestamp) -> Runtime {
    use moepie_core::{catalog::Model, gateway_settings::Inputs};
    struct Fixed(Timestamp);
    impl Clock for Fixed {
        fn now(&self) -> Timestamp {
            self.0
        }
    }
    Inputs::initialize(root, Default::default()).unwrap();
    let dir = root.join("v2");
    let file = ProviderFile::open(&dir.join("providers.json")).unwrap();
    for id in ["no-key", "facts", "waiting"] {
        let mut p = ProviderSettings::new(id);
        p.decide = Some("https://openrouter.ai/api/v1".into());
        if id != "no-key" {
            p.add_key("test-only", None).unwrap();
        }
        file.insert(p).unwrap();
    }
    for id in ["fresh", "unchanged", "stale", "mixed"] {
        let mut p = ProviderSettings::new(id);
        p.endpoints.chat = Some("http://127.0.0.1/v1".into());
        p.discovery.insert(
            "refreshEvery".into(),
            serde_json::value::to_raw_value("24h").unwrap(),
        );
        file.insert(p).unwrap();
    }
    let backup = dir.join("providers.json.bak");
    std::fs::remove_file(&backup).unwrap();
    std::fs::create_dir(&backup).unwrap();
    for (id, at) in [
        ("fresh", now),
        ("mixed", now),
        ("unchanged", now - SECOND),
        ("stale", Timestamp::UNIX_EPOCH),
        ("facts", now - SECOND),
    ] {
        LiveCache::new(&dir, id)
            .store(Live {
                fetched_at: Some(at.to_string()),
                models: vec![Model {
                    id: "saved".into(),
                    context: 8192,
                    ..Default::default()
                }],
                ..Default::default()
            })
            .unwrap();
    }
    Runtime::open(root, Arc::new(Fixed(now))).unwrap()
}

#[tokio::test(start_paused = true)]
async fn repairs_and_lost_readiness_retire_only_resolved_errors() {
    let root = std::env::temp_dir().join(format!("live-errors-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let now = Timestamp::UNIX_EPOCH + SECOND * 100_000;
    let runtime = failing_store(&root, now);
    let (_sender, mut stop) = watch::channel(());
    let report = Reports::default();
    let mut lists = Lists {
        regular: Some(Instant::now() + LIST_CHECK),
        ..Default::default()
    };
    let frame = runtime.pin();
    let waiting = frame.generation.providers.get("waiting").unwrap();
    // Consume the initial attempt without dispatching a request.
    assert!(
        lists
            .schedules
            .entry("waiting".into())
            .or_default()
            .initial_due(waiting, None, true, now)
    );
    report.update(&runtime, |errors| {
        for p in &frame.generation.providers.providers {
            let previous = Some(if p.id == "mixed" { now } else { now - SECOND });
            errors
                .providers
                .insert(p.id.clone(), FailedSave { previous });
            // A successful listing save can leave just the provider error.
            if p.id != "facts" {
                errors.listings.insert(
                    p.id.clone(),
                    FailedSave {
                        previous: Some(now - SECOND),
                    },
                );
            }
        }
    });
    lists.beat(&runtime, &mut stop, &Notify::new(), &report);
    std::fs::remove_dir_all(root).unwrap();
    let errors = report.failures.lock().unwrap();
    assert_eq!(
        failure_ids(&errors.providers),
        ["mixed", "waiting", "unchanged", "stale"].into()
    );
    assert_eq!(
        failure_ids(&errors.listings),
        ["waiting", "unchanged", "stale"].into()
    );
}

#[tokio::test(start_paused = true)]
async fn local_repair_waits_for_the_regular_check_and_wakes_the_reader() {
    use moepie_core::{catalog::Model, clock::SystemClock, gateway_settings::Inputs};
    let root = std::env::temp_dir().join(format!("live-repair-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    Inputs::initialize(&root, Default::default()).unwrap();
    let file = ProviderFile::open(&root.join("v2/providers.json")).unwrap();
    let mut account = ProviderSettings::new("p");
    account.account_only = true;
    file.insert(account).unwrap();
    let cache = LiveCache::new(&root.join("v2"), "p");
    cache
        .store(Live {
            fetched_at: Some(Timestamp::UNIX_EPOCH.to_string()),
            models: vec![Model {
                id: "offline".into(),
                ..Default::default()
            }],
            ..Default::default()
        })
        .unwrap();
    std::fs::write(cache.path(), b"{").unwrap();
    let runtime = Runtime::open(&root, Arc::new(SystemClock)).unwrap();
    let (_sender, mut stop) = watch::channel(());
    let mut lists = Lists {
        regular: Some(Instant::now() + LIST_CHECK),
        ..Default::default()
    };
    let wake = Notify::new();
    let report = Reports::default();
    lists.beat(&runtime, &mut stop, &wake, &report);
    assert_eq!(std::fs::read(cache.path()).unwrap(), b"{");
    lists.regular = None;
    lists.beat(&runtime, &mut stop, &wake, &report);
    assert!(cache.load().unwrap().unwrap().problem.is_none());
    assert_eq!(timeout(SECOND, wake.notified()).await, Ok(()));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_missing_or_unchanged_file_is_not_a_repair() {
    let stamp = Timestamp::UNIX_EPOCH;
    let failure = FailedSave {
        previous: Some(stamp),
    };
    assert!(!failure.replaced(None));
    assert!(!failure.replaced(Some(stamp)));
    assert!(failure.replaced(Some(stamp + SECOND)));
}

#[test]
fn next_beat_prunes_only_removed_ids() {
    let mut lists = Lists::default();
    for id in ["deleted", "disabled", "same"] {
        lists.schedules.insert(id.into(), Schedule::default());
    }
    let mut disabled = ProviderSettings::new("disabled");
    disabled.enabled = false;
    lists.retain_current(&ProviderSet {
        version: ProviderSet::VERSION,
        providers: vec![disabled, ProviderSettings::new("same")],
    });
    assert_eq!(lists.schedules.len(), 2);
    assert!(lists.schedules.contains_key("disabled"));
    assert!(lists.schedules.contains_key("same"));
    assert!(!lists.schedules.contains_key("deleted"));
}
