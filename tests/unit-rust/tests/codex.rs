//! Synthetic seats only. All paths belong to a TestSandbox.
use moepie_core::{
    accounts::{AccountKey, SavedLogin},
    clock::{SystemClock, Timestamp},
    gateway_settings::{GatewaySettings, Inputs},
    logins::{Connection, Error, Ticket},
    providers::{ProviderFile, ProviderSettings, ProviderStore},
};
use moepie_server::live::Runtime;
use moepie_unit_tests::TestSandbox;
use serde_json::{Value, json, value::to_raw_value};
use std::{fs, sync::Arc};

fn home() -> TestSandbox {
    let h = TestSandbox::new();
    Inputs::initialize(h.home(), GatewaySettings::default()).unwrap();
    h
}
fn providers(h: &TestSandbox) -> ProviderFile {
    ProviderFile::open(&h.path("v2/providers.json")).unwrap()
}
fn key(id: &str) -> AccountKey {
    AccountKey {
        provider: "codex".into(),
        id: id.into(),
    }
}
fn read(h: &TestSandbox, path: &str) -> Value {
    serde_json::from_slice(&fs::read(h.path(path)).unwrap()).unwrap()
}
fn seat(s: &SavedLogin) -> Result<String, Error> {
    Ok(
        serde_json::from_str::<Value>(s.record.get()).unwrap()["auth"]["tokens"]["account_id"]
            .as_str()
            .unwrap()
            .to_owned(),
    )
}
#[test]
fn signing_in_does_not_normalize_an_unrelated_legacy_workspace() {
    let h = home();
    let mut p = ProviderSettings::new("codex");
    p.account_only = true;
    let revision = providers(&h)
        .insert(p)
        .unwrap()
        .get("codex")
        .unwrap()
        .revision();
    let sibling = r#"{ "agent":"codex", "user":"a · Team", "offUntil":"2000-01-01T00:00:00Z", "auth":{"tokens":{"account_id":"ws-one"}}, "opaque":1e400 }"#;
    fs::write(h.path("logins.json"), format!("[{sibling}]")).unwrap();
    let rt = Runtime::open(h.home(), Arc::new(SystemClock)).unwrap();
    let t = Ticket::begin(rt.pin().accounts.clone().unwrap(), key(""), revision, None).unwrap();
    let c = Connection {
        seat: "ws-two".into(),
        user: "a · Team · ws-two".into(),
        fields: [(
            "auth".into(),
            to_raw_value(&json!({"tokens":{"account_id":"ws-two"}})).unwrap(),
        )]
        .into(),
    };
    let receipt = t
        .commit(
            c,
            Timestamp::from_second(2_000_000_000).unwrap(),
            seat,
            || true,
        )
        .unwrap();
    assert!(!receipt.key.id.is_empty());
    assert!(
        fs::read_to_string(h.path("logins.json"))
            .unwrap()
            .contains(sibling)
    );
    assert_eq!(
        fs::read_to_string(h.path("logins.json.bak")).unwrap(),
        format!("[{sibling}]")
    );
}
