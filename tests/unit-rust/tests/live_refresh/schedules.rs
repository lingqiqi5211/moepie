use super::*;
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
    let result = commit_pair(&cache, live.clone(), &stop, || {
        assert_eq!(cache.load().unwrap().unwrap().value.models[0].id, "added");
        file.update("p", &set.get("p").unwrap().revision(), |row| {
            row.models.push("added".into());
            Ok(())
        })
        .unwrap();
        drop(sender);
        Ok(())
    });
    let saved = cache.load().unwrap();
    let providers = file.reload().unwrap();
    std::fs::remove_dir_all(root).unwrap();
    assert_eq!(providers.get("p").unwrap().models, ["added"]);
    assert_eq!(result, Ok(()));
    assert_eq!(saved.unwrap().value.models[0].id, "added");
    assert_eq!(
        commit_pair(&cache, live, &stop, || panic!("already stopped")),
        Err(FetchError::Conflict)
    );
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
        provider.endpoints.chat = Some("http://127.0.0.1/v1".into());
        file.insert(provider).unwrap();
    }
    let runtime = Runtime::open(&root, Arc::new(SystemClock)).unwrap();
    let (_sender, mut stop) = watch::channel(());
    let lists = spawn_blocking(move || {
        let mut lists = Lists::default();
        let report = Reports::default();
        lists.beat(&runtime, &mut stop, &Notify::new(), &report);
        report.update(&runtime, |errors| {
            errors.listings = HashSet::from(["deleted".into(), "enabled".into()]);
        });
        lists.beat(&runtime, &mut stop, &Notify::new(), &report);
        assert_eq!(
            report.failures.lock().unwrap().listings,
            HashSet::from(["enabled".to_owned()])
        );
        lists
    })
    .await
    .unwrap();
    std::fs::remove_dir_all(root).unwrap();
    assert_eq!(lists.schedules.len(), 1);
    assert!(lists.schedules.contains_key("enabled"));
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
