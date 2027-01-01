use super::{ProviderFile, ProviderStore, TestSandbox, entry, fs, rev};
use serde_json::Value;

#[test]
fn insert_persists_a_normalized_display_name() {
    let sandbox = TestSandbox::new();
    let path = sandbox.path("providers.json");
    let store = ProviderFile::create(&path).expect("empty provider file");
    let mut provider = entry("relay");
    provider.name = "  Re\u{1b}[2J\u{7}la\ry\u{7f}\n\t  la\u{85}b  ".into();
    let published = store
        .insert(provider)
        .map(|set| set.get("relay").map(|p| p.name.clone()));
    let bytes = fs::read(&path).expect("provider file exists");
    let disk: Value = serde_json::from_slice(&bytes).expect("valid provider JSON");
    assert_eq!(
        (published, disk["providers"][0]["name"].as_str()),
        (Ok(Some("Re[2Jlay lab".into())), Some("Re[2Jlay lab"))
    );
}

#[test]
fn update_trims_plain_display_names_and_preserves_internal_spaces() {
    let sandbox = TestSandbox::new();
    let path = sandbox.path("providers.json");
    let store = ProviderFile::create(&path).expect("empty provider file");
    let initial = store.insert(entry("relay")).expect("valid provider");
    let saved = store
        .update("relay", &rev(&initial, "relay"), |p| {
            p.name = "\u{2003}Relay  lab\u{a0}".into();
            Ok(())
        })
        .map(|set| set.get("relay").map(|p| p.name.clone()));
    assert_eq!(saved, Ok(Some("Relay  lab".into())));
}

#[test]
fn open_normalizes_display_names_from_older_files() {
    let sandbox = TestSandbox::new();
    let path = sandbox.path("providers.json");
    let mut fixture = serde_json::json!({
        "version": 1,
        "providers": [entry("old-relay"), entry("old-lab")],
    });
    fs::write(&path, fixture.to_string()).expect("write clean provider fixture");
    ProviderFile::open(&path).expect("clean names must make a valid provider file");
    fixture["providers"][0]["name"] = "  Ol\u{1b}[2Jd\r\u{7f}\n\t  re\u{85}lay  ".into();
    fixture["providers"][1]["name"] = "\u{2003}Old  lab\u{a0}".into();
    let legacy = serde_json::to_vec(&fixture).expect("serialize legacy provider fixture");
    fs::write(&path, &legacy).expect("write legacy provider fixture");
    let names = ProviderFile::open(&path).map(|store| {
        store
            .snapshot()
            .providers
            .iter()
            .map(|p| p.name.clone())
            .collect::<Vec<_>>()
    });
    let after = fs::read(&path).expect("original provider file exists");
    assert_eq!(
        (names, after.as_slice()),
        (
            Ok(vec!["Ol[2Jd relay".into(), "Old  lab".into()]),
            legacy.as_slice()
        )
    );
}
