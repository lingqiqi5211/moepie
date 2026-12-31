use super::*;
use moepie_core::{
    clock::{Clock, SystemClock},
    gateway_settings::Inputs,
    providers::{ProviderFile, ProviderStore},
};
use serde_json::json;
use std::fs;

#[test]
fn f1a_d3_google_quota_rotation_requires_the_same_grant_and_policy() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path();
    Inputs::initialize(root, Default::default()).unwrap();
    ProviderFile::open(&root.join("v2/providers.json"))
        .unwrap()
        .insert(gemini::provider())
        .unwrap();
    let now = SystemClock.now();
    let write_login = |access, refresh, enabled| {
        let pending = root.join("pending.json");
        fs::write(&pending, json!([{"id":"seat","user":"quota@example.invalid","agent":"gemini","on":enabled,
            "auth":{"access_token":access,"refresh_token":refresh,"expiry_date":now.as_millisecond()+600_000}}]).to_string()).unwrap();
        let path = root.join("logins.json");
        if cfg!(windows) && path.exists() {
            fs::remove_file(&path).unwrap();
        }
        fs::rename(&pending, path).unwrap();
    };
    write_login("old-access-fixture", "same-refresh-fixture", true);
    let rt = Runtime::open(root, Arc::new(SystemClock)).unwrap();
    let entry = rt.pin();
    let key = AccountKey {
        provider: gemini::ID.into(),
        id: "seat".into(),
    };
    let check = Check {
        generation: &entry.generation,
        key: &key,
        user: "quota@example.invalid",
        model: None,
        test_off: false,
    };
    let before = check.ready(&rt).unwrap();

    write_login("new-access-fixture", "same-refresh-fixture", true);
    let mut after = check.ready(&rt).unwrap();
    // A saved-file change publishes a new generation. Hold the connection
    // policy fixed here to exercise the narrower same-generation classifier.
    assert!(!Arc::ptr_eq(&entry.generation, &rt.pin().generation));
    after.connections = before.connections.clone();
    assert_eq!(before.verify_usage(&after, true), Err(Error::Busy));
    assert_eq!(before.verify_usage(&after, false), Err(Error::Conflict));
    after.project = "different-project".into();
    assert_eq!(before.verify_usage(&after, true), Err(Error::Conflict));

    write_login(
        "replacement-access-fixture",
        "different-refresh-fixture",
        true,
    );
    let mut replacement = check.ready(&rt).unwrap();
    replacement.connections = before.connections.clone();
    assert_eq!(
        before.verify_usage(&replacement, true),
        Err(Error::Conflict)
    );

    write_login(
        "replacement-access-fixture",
        "different-refresh-fixture",
        false,
    );
    assert!(matches!(
        check.ready(&rt),
        Err(Error::Conflict | Error::Missing)
    ));
}
