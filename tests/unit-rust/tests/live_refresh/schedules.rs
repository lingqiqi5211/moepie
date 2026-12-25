use super::*;
use moepie_core::providers::ProviderSet;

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
