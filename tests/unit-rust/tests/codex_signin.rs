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

#[path = "codex_signin/activation.rs"]
mod activation;
#[path = "codex_signin/network.rs"]
mod network;
#[path = "codex_signin/review.rs"]
mod review;
#[cfg(unix)]
#[path = "codex_signin/security.rs"]
mod security;
#[path = "codex_signin/workspaces.rs"]
mod workspaces;
#[test]
fn helper_program() {
    if let Some(role) = moepie_unit_tests::role() {
        network::worker(&role)
    }
}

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
    let fields: std::collections::HashMap<&str, &serde_json::value::RawValue> =
        serde_json::from_str(s.record.get()).map_err(|_| Error::Storage)?;
    let auth: Value = serde_json::from_str(fields["auth"].get()).map_err(|_| Error::Storage)?;
    auth["tokens"]["account_id"]
        .as_str()
        .map(str::to_owned)
        .ok_or(Error::Conflict)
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
    for race in ["cancel", "insert", "login", "other-home", "config", "none"] {
        let h = home();
        let (ticket, pending, c) = attempt(&h);
        match race {
            "insert" => {
                let mut p = ProviderSettings::new("codex");
                p.account_only = true;
                providers(&h).insert(p).unwrap();
            }
            "login" => put(&h, ".codex", auth("ws-two", "external")),
            "other-home" => put(&h, ".codex-other", auth("ws-one", "elsewhere")),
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
            if race == "other-home" {
                assert_eq!(
                    read(&h, ".codex-other/auth.json"),
                    auth("ws-one", "elsewhere")
                );
            }
            if race == "login" {
                assert_eq!(read(&h, ".codex/auth.json"), auth("ws-two", "external"));
            } else {
                assert!(!h.path(".codex/auth.json").exists());
            }
        }
    }
}
fn library(h: &TestSandbox) -> Arc<moepie_core::accounts::Library> {
    Arc::new(
        moepie_core::accounts::Library::new(
            h.home(),
            Arc::new(SystemClock),
            vec![Arc::new(moepie_core::accounts::StoredSource(
                "codex".into(),
            ))],
        )
        .unwrap(),
    )
}
#[test]
fn switching_saves_latest_bytes_and_signing_out_does_not_restore_a_sibling() {
    let h = home();
    let db = library(&h);
    let local = local(&h);
    let now = Timestamp::UNIX_EPOCH;
    put(&h, ".codex", auth("ws-one", "fresh"));
    let initial = json!([{"agent":"codex","id":"one","user":"A","auth":auth("ws-one","old")},{"agent":"codex","id":"two","user":"A · ws-two","auth":auth("ws-two","next"),"on":true}]);
    fs::write(h.path("logins.json"), initial.to_string()).unwrap();
    local.switch(&db, &key("two"), now).unwrap();
    assert_eq!(read(&h, ".codex/auth.json"), auth("ws-two", "next"));
    assert_eq!(read(&h, "logins.json")[0]["auth"], auth("ws-one", "fresh"));
    assert_eq!(read(&h, "logins.json")[0]["on"], true);
    local.forget(&db, &key("one"), now).unwrap();
    assert_eq!(read(&h, ".codex/auth.json"), auth("ws-two", "next"));
    local.forget(&db, &key("two"), now).unwrap();
    assert!(!h.path(".codex/auth.json").exists());
    assert_eq!(read(&h, "logins.json"), json!([]));
}
#[test]
fn access_only_reimport_keeps_id_and_never_switches_or_steals_a_home() {
    let h = home();
    let db = library(&h);
    let local = local(&h);
    let now = Timestamp::UNIX_EPOCH;
    let bytes = |workspace, token| {
        let mut value = auth(workspace, token);
        value["tokens"]
            .as_object_mut()
            .unwrap()
            .remove("refresh_token");
        value.to_string().into_bytes()
    };
    let import = |token| local.import_access_only(&db, &bytes("ws-one", token), now);
    let k = import("first").unwrap();
    let path = h.path("logins.json");
    let before = fs::read(&path).unwrap();
    let backup = h.path("logins.json.bak");
    assert!(!backup.exists());
    let reopened = library(&h);
    assert_eq!(
        local.import_access_only(&reopened, &bytes("ws-one", "first"), now),
        Ok(k.clone())
    );
    assert_eq!(fs::read(&path).unwrap(), before);
    assert!(!backup.exists());
    assert_eq!(
        local.import_access_only(&reopened, &bytes("ws-two", "first"), now),
        Err(Error::Conflict)
    );
    assert_eq!(fs::read(&path).unwrap(), before);
    assert!(local.switch(&db, &k, now).is_err());
    let first = local.checkout(&db, &k, now).unwrap();
    assert!(first.access_only);
    local
        .reject_access_only(&db, &k, &first.auth.observed().unwrap(), now)
        .unwrap();
    let rejected = fs::read(&path).unwrap();
    let prior_backup = fs::read(&backup).unwrap();
    let reopened = library(&h);
    assert_eq!(
        local.import_access_only(&reopened, &bytes("ws-one", "first"), now),
        Ok(k.clone())
    );
    assert!(matches!(
        local.checkout(&reopened, &k, now),
        Err(Error::Refused)
    ));
    assert_eq!(fs::read(&path).unwrap(), rejected);
    assert_eq!(fs::read(&backup).unwrap(), prior_backup);
    assert_eq!(import("second").unwrap(), k);
    assert!(
        local
            .reject_access_only(&db, &k, &first.auth.observed().unwrap(), now)
            .is_err()
    );
    assert_eq!(
        local.checkout(&db, &k, now).unwrap().auth.access().0,
        b"second"
    );
    let before = fs::read(&path).unwrap();
    let dir = ".codex-other";
    put(&h, dir, auth("ws-one", "outside"));
    let local_file = h.path(dir).join("auth.json");
    let outside = fs::read(&local_file).unwrap();
    assert_eq!(import("second"), Err(Error::Conflict));
    assert_eq!(import("third"), Err(Error::Conflict));
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(fs::read(local_file).unwrap(), outside);
    assert!(!h.path(".codex/auth.json").exists());
}
#[test]
fn access_only_reimport_rejects_unconfirmed_saved_owners() {
    for (scenario, other) in [
        ("ordinary", None),
        ("same-seat", Some(("two", "ws-one", "other"))),
        ("same-key", Some(("one", "ws-two", "other"))),
        ("same-token", Some(("two", "ws-two", "first"))),
        ("unknown-seat", Some(("two", "", "first"))),
        ("disabled", None),
    ] {
        let h = home();
        let local = local(&h);
        let db = library(&h);
        let one = auth("ws-one", "first");
        let mut rows = vec![
            json!({"agent":"codex","id":"one","user":"first","auth":one,"accessOnly":scenario != "ordinary"}),
        ];
        if let Some((id, workspace, token)) = other {
            rows.push(json!({"agent":"codex","id":id,"user":"second","auth":auth(workspace, token),"accessOnly":true}));
        }
        if scenario == "disabled" {
            fs::write(h.path("settings.json"), r#"{"noAccountDiscovery":true}"#).unwrap();
        }
        let path = h.path("logins.json");
        let before = serde_json::to_vec_pretty(&rows).unwrap();
        fs::write(&path, &before).unwrap();
        assert_eq!(
            local.import_access_only(&db, one.to_string().as_bytes(), Timestamp::UNIX_EPOCH),
            Err(if scenario == "disabled" {
                Error::Unavailable
            } else {
                Error::Conflict
            }),
            "{scenario}"
        );
        assert_eq!(fs::read(&path).unwrap(), before);
        assert!(!h.path("logins.json.bak").exists());
        assert!(!h.path(".codex/auth.json").exists());
    }
}
#[test]
fn late_rotation_keeps_the_new_token_private_without_restoring_the_old_login() {
    for change in [
        "switch", "exit", "renew", "config", "bookmark", "row", "sibling", "none",
    ] {
        let h = home();
        let db = library(&h);
        let local = local(&h);
        let now = Timestamp::UNIX_EPOCH;
        put(&h, ".codex", auth("ws-one", "first"));
        let bookmark = json!([{"agent":"codex","id":"one","user":"A","auth":auth("ws-one","old")}]);
        fs::write(h.path("logins.json"), bookmark.to_string()).unwrap();
        let _guard =
            moepie_core::logins::rotation_lock(h.home(), std::time::Duration::from_secs(1))
                .unwrap();
        let previous = local.rotation(&db, &key("one"), now).unwrap();
        assert_eq!(previous.auth.access().0, b"first");
        let next = previous
            .auth
            .rotated(&json!({"access_token":"new","refresh_token":"new-r"}), now)
            .unwrap();
        match change {
            "switch" => put(&h, ".codex", auth("ws-two", "external")),
            "exit" => fs::remove_file(h.path(".codex/auth.json")).unwrap(),
            "renew" => put(&h, ".codex", auth("ws-one", "outside")),
            "config" => fs::write(
                h.path(".codex/config.toml"),
                "cli_auth_credentials_store='ephemeral'",
            )
            .unwrap(),
            "bookmark" => fs::write(h.path("logins.json"), "[]").unwrap(),
            "row" => {
                let mut changed = bookmark.clone();
                changed[0]["on"] = json!(true);
                fs::write(h.path("logins.json"), changed.to_string()).unwrap();
            }
            "sibling" => put(&h, ".codex-other", auth("ws-two", "sibling")),
            _ => (),
        }
        let before = fs::read(h.path(".codex/auth.json")).ok();
        let rows = fs::read(h.path("logins.json")).unwrap();
        let result = previous.persist(&local, &db, &next, now);
        let copies: Vec<_> = fs::read_dir(h.home())
            .unwrap()
            .flatten()
            .filter(|f| {
                f.file_name()
                    .to_string_lossy()
                    .starts_with("codex-recovery-")
            })
            .collect();
        if change == "none" {
            result.unwrap();
            assert!(copies.is_empty());
            assert_eq!(
                read(&h, ".codex/auth.json")["tokens"]["refresh_token"],
                "new-r"
            );
            assert_eq!(
                read(&h, "logins.json")[0]["auth"],
                read(&h, ".codex/auth.json")
            );
        } else {
            assert_eq!(result, Err(Error::Recovery));
            assert_eq!(fs::read(h.path(".codex/auth.json")).ok(), before);
            assert_eq!(fs::read(h.path("logins.json")).unwrap(), rows);
            assert_eq!(copies.len(), 1);
            let recovered: Value =
                serde_json::from_slice(&fs::read(copies[0].path()).unwrap()).unwrap();
            assert_eq!(recovered["tokens"]["refresh_token"], "new-r");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(
                    copies[0].metadata().unwrap().permissions().mode() & 0o077,
                    0
                );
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
