use moepie_core::{
    access::{AccountRef, Accounts},
    accounts::{
        AccountKey, Discovery, Edit, Error, Library, Login, LoginState, Mode, Replacement,
        SavedLogin, Setting, Source, Store, StoredSource,
    },
    clock::Timestamp,
    providers::{ProviderFile, ProviderSet, ProviderSettings, ProviderStore},
};

use moepie_unit_tests::{ManualClock, TestSandbox, role};
use serde_json::{Value, json, value::to_raw_value};
use std::{fs, path::Path, sync::Arc, time::Duration};

#[path = "accounts/channels.rs"]
mod channels;
#[path = "accounts/compat.rs"]
mod compat;
#[path = "accounts/contention.rs"]
mod contention;
#[path = "accounts/legacy.rs"]
mod legacy;
#[path = "accounts/mixed.rs"]
mod mixed;
#[path = "accounts/planning.rs"]
mod planning;
#[path = "accounts/recovery.rs"]
mod recovery;
#[path = "accounts/renewal.rs"]
mod renewal;
#[path = "accounts/storage.rs"]
mod storage;

const NOW: Timestamp = Timestamp::UNIX_EPOCH;
fn later() -> Timestamp {
    Timestamp::from_second(90).unwrap()
}
fn clock() -> Arc<ManualClock> {
    Arc::new(ManualClock::at("1970-01-01T00:00:00Z"))
}
fn library(root: &Path) -> Arc<Library> {
    Arc::new(Library::new(root, clock(), vec![Arc::new(StoredSource("pool".into()))]).unwrap())
}
fn key(id: &str) -> AccountKey {
    AccountKey {
        provider: "pool".into(),
        id: id.into(),
    }
}
fn set(id: &str, setting: Setting) -> Edit {
    Edit::Set {
        key: key(id),
        setting,
    }
}
fn provider() -> ProviderSettings {
    let mut p = ProviderSettings::new("pool");
    p.account_only = true;
    p.models = vec!["model".into()];
    p
}
fn providers() -> Arc<ProviderSet> {
    Arc::new(ProviderSet {
        version: 1,
        providers: vec![provider()],
    })
}
const TWO: &str = r#"[{"agent":"pool","user":"North","id":"a","on":true,"auth":{"token":"private-a"}},{"agent":"pool","user":"South","id":"b","on":true,"auth":{"token":"private-b"}}]"#;
fn fixture() -> (TestSandbox, Arc<Library>) {
    let home = TestSandbox::new();
    fs::write(home.path("logins.json"), TWO).unwrap();
    let store = library(home.home());
    store.reload(NOW).unwrap();
    (home, store)
}

#[test]
fn helper_program() {
    let Some(role) = role() else {
        return;
    };
    if role == "log-transitions" {
        return recovery::transitions();
    }
    let store = library(Path::new("."));
    if matches!(role.as_str(), "a" | "b" | "single-a") {
        return storage::writer(&store, &role);
    }
    store.reload(NOW).unwrap();
    match role.as_str() {
        "off" => {
            let snapshot = store.snapshot(&providers(), NOW).unwrap();
            assert_eq!(snapshot.discovery, Discovery::Disabled);
            assert!(snapshot.accounts.is_empty());
            assert_eq!(
                store.edit(set("a", Setting::Off), NOW),
                Err(Error::DiscoveryOff)
            );
        }
        "enabled" => assert_eq!(
            store.snapshot(&providers(), NOW).unwrap().accounts["pool"].len(),
            2
        ),
        _ => panic!("unexpected role"),
    }
}

/// A host can keep its own credentials and publish only account facts.
struct Example;

impl Source for Example {
    fn provider(&self) -> &str {
        "example"
    }

    fn agent(&self) -> &str {
        "plugin:example"
    }

    fn logins(&self, _: &[SavedLogin], now: Timestamp) -> Result<Vec<Login>, Error> {
        Ok(vec![Login {
            key: AccountKey {
                provider: self.provider().into(),
                id: "seat-7".into(),
            },
            agent: self.agent().into(),
            user: "North".into(),
            plan: "Team".into(),
            seen: Some(now),
            active: false,
            first: false,
            on: false,
            paused: false,
            off_until: None,
            own: false,
            switchable: false,
            returns: true,
            lapsed: Some(moepie_core::accounts::Lapse::new("Sign in again")?),
            expires: None,
            listed: None,
        }])
    }
}

#[test]
fn disabled_login_keeps_its_public_pin_across_a_rename() {
    let source: &dyn Source = &Example;
    let mut rows = source.logins(&[], Timestamp::UNIX_EPOCH).unwrap();
    let login = &mut rows[0];
    assert!(!login.on && !login.own && !login.switchable && login.returns);
    assert_eq!(login.lapsed.unwrap().reason(), "Sign in again");
    const LONG: &str = match std::str::from_utf8(&[b'x'; 121]) {
        Ok(s) => s,
        Err(_) => unreachable!(),
    };
    for reason in ["bad\nline", " ", LONG] {
        assert!(moepie_core::accounts::Lapse::new(reason).is_err());
    }
    let pin = login.key.pin();
    assert_eq!(pin, "example/seat-7");
    login.user = "South".into();
    login.plan = "Personal".into();
    assert_eq!(login.key.pin(), pin);

    let known = [AccountRef {
        provider: &login.key.provider,
        id: &login.key.id,
        label: &login.user,
    }];
    assert!(Accounts::resolve(&[pin], &known).is_ok());
    assert!(Accounts::resolve(&["other/seat-7".into()], &known).is_err());
    assert!(Accounts::resolve(&["example/North".into()], &known).is_err());
}
