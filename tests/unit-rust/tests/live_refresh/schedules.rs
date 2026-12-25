use super::*;
use moepie_core::providers::ProviderSet;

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
        lists.beat(&runtime, &mut stop, &Notify::new());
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
