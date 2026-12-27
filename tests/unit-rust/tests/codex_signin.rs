//! Synthetic seats only. All paths belong to a TestSandbox.
use moepie_core::accounts::{Store, codex::Codex};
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
fn local(h: &TestSandbox) -> Codex {
    Codex::isolated(h.home(), h.path(".codex"), None)
}
fn auth(workspace: &str, token: &str) -> Value {
    // Synthetic JWT payload {"email":"a@example.invalid"}.
    json!({"auth_mode":"chatgpt","tokens":{"id_token":"x.eyJlbWFpbCI6ImFAZXhhbXBsZS5pbnZhbGlkIn0.x","account_id":workspace,"access_token":token,"refresh_token":format!("rotate-{token}")}})
}
fn put(h: &TestSandbox, dir: &str, data: Value) {
    fs::create_dir_all(h.path(dir)).unwrap();
    fs::write(h.path(dir).join("auth.json"), data.to_string()).unwrap();
}
#[test]
fn discovery_is_opt_in_and_never_creates_a_provider_on_disk() {
    let h = home();
    put(&h, ".codex", auth("ws-one", "one"));
    put(&h, ".codex-other", auth("ws-one", "one"));
    put(&h, "codex-pool/two", auth("ws-two", "two"));
    let path = h.path("v2/providers.json");
    let before = fs::read(&path).unwrap();
    let isolated = Runtime::open(h.home(), Arc::new(SystemClock)).unwrap();
    assert!(isolated.pin().generation.providers.get("codex").is_none());
    let rt = Runtime::with_codex(h.home(), Arc::new(SystemClock), local(&h)).unwrap();
    let f = rt.pin();
    let snapshot = f
        .accounts
        .as_ref()
        .unwrap()
        .snapshot(&f.generation.providers, Timestamp::UNIX_EPOCH)
        .unwrap();
    let rows = &snapshot.accounts["codex"];
    assert_eq!(rows.len(), 2);
    assert_eq!(rows.iter().filter(|r| r.login.active).count(), 1);
    assert_ne!(rows[0].login.key, rows[1].login.key);
    assert_eq!(fs::read(path).unwrap(), before);
    assert!(!h.path("logins.json").exists());
    let mut p = ProviderSettings::new("codex");
    p.account_only = true;
    p.enabled = false;
    providers(&h).insert(p).unwrap();
    rt.reload().unwrap();
    let next = rt.pin();
    assert!(!next.generation.providers.get("codex").unwrap().enabled);
    assert!(next.accounts.is_none());
}
#[test]
fn conflicting_provider_and_api_key_do_not_become_chatgpt() {
    let h = home();
    put(&h, ".codex", json!({"OPENAI_API_KEY":"fixture"}));
    let rt = Runtime::with_codex(h.home(), Arc::new(SystemClock), local(&h)).unwrap();
    assert!(rt.pin().generation.providers.get("codex").is_none());
    let mut p = ProviderSettings::new("codex");
    p.endpoints.chat = Some("https://relay.invalid/v1".into());
    providers(&h).insert(p).unwrap();
    put(&h, ".codex", auth("ws-one", "one"));
    rt.reload().unwrap();
    assert!(
        !rt.pin()
            .generation
            .providers
            .get("codex")
            .unwrap()
            .account_only
    );
    assert!(rt.pin().accounts.is_none());
    assert_eq!(read(&h, ".codex/auth.json"), auth("ws-one", "one"));
}
fn attempt(h: &TestSandbox) -> (Ticket, moepie_core::accounts::codex::Pending, Connection) {
    let library = Arc::new(
        moepie_core::accounts::Library::new(
            h.home(),
            Arc::new(SystemClock),
            vec![Arc::new(moepie_core::accounts::StoredSource(
                "codex".into(),
            ))],
        )
        .unwrap(),
    );
    let ticket = Ticket::add_codex(library).unwrap();
    let pending = local(h).begin(h.home(), Timestamp::UNIX_EPOCH).unwrap();
    let c =
        moepie_core::accounts::codex::Auth::parse(auth("ws-one", "fresh").to_string().as_bytes())
            .unwrap()
            .connection(Timestamp::UNIX_EPOCH)
            .unwrap();
    (ticket, pending, c)
}
#[test]
fn first_login_only_commits_after_claim_and_checks_provider_and_local_generation() {
    for race in ["cancel", "insert", "login", "config", "none"] {
        let h = home();
        let (ticket, pending, c) = attempt(&h);
        match race {
            "insert" => {
                let mut p = ProviderSettings::new("codex");
                p.account_only = true;
                providers(&h).insert(p).unwrap();
            }
            "login" => put(&h, ".codex", auth("ws-two", "external")),
            "config" => {
                fs::create_dir_all(h.path(".codex")).unwrap();
                fs::write(
                    h.path(".codex/config.toml"),
                    "cli_auth_credentials_store='ephemeral'",
                )
                .unwrap();
            }
            _ => (),
        }
        let before = fs::read(h.path("v2/providers.json")).unwrap();
        let receipt = pending.commit(ticket, c, Timestamp::UNIX_EPOCH, || race != "cancel");
        if race == "none" {
            assert!(receipt.is_ok());
            assert_eq!(read(&h, ".codex/auth.json"), auth("ws-one", "fresh"));
            assert_eq!(read(&h, "logins.json")[0]["on"], false);
            assert!(providers(&h).snapshot().get("codex").unwrap().account_only);
        } else {
            assert!(receipt.is_err(), "{race}");
            assert_eq!(fs::read(h.path("v2/providers.json")).unwrap(), before);
            assert!(!h.path("logins.json").exists());
            if race == "login" {
                assert_eq!(read(&h, ".codex/auth.json"), auth("ws-two", "external"));
            } else {
                assert!(!h.path(".codex/auth.json").exists());
            }
        }
    }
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
