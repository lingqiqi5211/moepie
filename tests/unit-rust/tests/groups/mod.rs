use jiff::Timestamp;
use moepie_core::{
    catalog::{self, Metadata, Preferences},
    providers::{ProviderSet, ProviderSettings},
    routes::groups::*,
};
use serde_json::{Value, from_value};
pub fn provider(id: &str, models: &[&str]) -> ProviderSettings {
    let mut p = ProviderSettings::new(id);
    p.endpoints.chat = Some("https://relay.invalid/v1".into());
    p.add_key("example", None).unwrap();
    p.models = models.iter().map(|x| x.to_string()).collect();
    p
}
pub fn inputs(ps: Vec<ProviderSettings>, prefs: Preferences) -> Inputs {
    let set = ProviderSet {
        version: 1,
        providers: ps,
    };
    let now = Timestamp::UNIX_EPOCH;
    let (catalog, metadata) = catalog::Snapshot::build_shared(
        &set,
        &prefs,
        Metadata::default(),
        &Default::default(),
        now,
    )
    .unwrap();
    Inputs {
        providers: set.into(),
        catalog: catalog.into(),
        metadata,
        preferences: prefs.into(),
        now,
        defaults: Defaults::default(),
    }
}
pub fn sample() -> Inputs {
    inputs(
        vec![
            provider("a", &["x", "y", "gpt-demo", "tag:low", "odd:fast"]),
            provider("b", &["x", "z"]),
        ],
        Preferences::default(),
    )
}
pub fn snap(v: Value) -> Snapshot {
    Snapshot::build(sample(), from_value(v).unwrap())
}
pub fn group(v: Value) -> Group {
    from_value(v).unwrap()
}
pub fn paths(ms: &[Member]) -> Vec<String> {
    ms.iter().map(Member::spelled).collect()
}
