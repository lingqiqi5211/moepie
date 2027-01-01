use super::*;
#[path = "security/diagnostics.rs"]
mod diagnostics;
#[path = "security/review.rs"]
mod review;
#[path = "security/secondary_auto.rs"]
mod secondary_auto;
#[path = "security/stale_home.rs"]
mod stale_home;
use moepie_core::{
    accounts::{Source, codex::Auth},
    secrets::Security,
};
use std::{os::unix::fs::symlink, path::Path, time::Duration};
const NOW: Timestamp = Timestamp::UNIX_EPOCH;
pub(super) fn fixture(h: &TestSandbox, mode: &str) -> Codex {
    with_helper(h, mode, |program| {
        Security::fixture(program, Duration::from_secs(5), Duration::from_secs(3)).unwrap()
    })
}
fn with_helper(h: &TestSandbox, mode: &str, helper: impl FnOnce(&Path) -> Security) -> Codex {
    let program = h.path("security");
    let script =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/codex_signin/security-fixture.sh");
    symlink(script, &program).unwrap();
    let backend = helper(&program);
    fs::create_dir_all(h.path(".codex")).unwrap();
    fs::write(
        h.path(".codex/config.toml"),
        format!("cli_auth_credentials_store='{mode}'"),
    )
    .unwrap();
    Codex::isolated(h.home(), h.path(".codex"), Some(backend))
}
fn calls(h: &TestSandbox, verb: &str) -> usize {
    fs::read_to_string(h.path("calls"))
        .unwrap_or_default()
        .lines()
        .filter(|l| l.starts_with(verb))
        .count()
}
fn save(h: &TestSandbox, local: &Codex, token: &str) -> Result<(), Error> {
    let db = library(h);
    let ticket = Ticket::add_codex(db)?;
    let connection = Auth::parse(auth("ws-one", token).to_string().as_bytes())?.connection(NOW)?;
    local
        .begin(h.home(), NOW)?
        .commit(ticket, connection, NOW, || true)
        .map(drop)
}
#[test]
fn disabled_unreadable_or_conflicting_settings_never_start_security() {
    for case in ["true", "\"unknown\"", "disabled", "collision"] {
        let h = home();
        let local = fixture(&h, "keyring");
        fs::write(h.path("item"), auth("ws-one", "one").to_string()).unwrap();
        if matches!(case, "disabled" | "collision") {
            let mut p = ProviderSettings::new("codex");
            if case == "disabled" {
                p.account_only = true;
                p.enabled = false;
            } else {
                p.endpoints.chat = Some("https://relay.invalid/v1".into());
            }
            providers(&h).insert(p).unwrap();
        } else {
            fs::write(
                h.path("settings.json"),
                format!("{{\"noAccountDiscovery\":{case}}}"),
            )
            .unwrap();
            assert!(local.begin(h.home(), NOW).is_err());
        }
        let rt = Runtime::with_codex(h.home(), Arc::new(SystemClock), local).unwrap();
        rt.reload().unwrap();
        assert!(!h.path("calls").exists());
        assert!(!h.path("logins.json").exists());
    }
}
fn keychain_account(path: &Path) -> String {
    let path = path.canonicalize().unwrap();
    let mark = moepie_core::accounts::codex::challenge(path.to_str().unwrap().as_bytes());
    let mut bits = 0u128;
    for b in mark.bytes().take(11) {
        bits = bits * 64
            + b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_"
                .iter()
                .position(|x| *x == b)
                .unwrap() as u128;
    }
    format!("cli|{:016x}", bits >> 2)
}

#[test]
fn keychain_canonical_name_single_prompt_stat_refusal_and_retry() {
    let h = home();
    let local = fixture(&h, "keyring");
    fs::write(h.path("item"), auth("ws-one", "one").to_string()).unwrap();
    fs::write(h.path("wait"), []).unwrap();
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| assert!(local.discover(h.home(), NOW).unwrap().present()));
        }
    });
    assert_eq!(calls(&h, "get"), 1);
    fs::remove_file(h.path("wait")).unwrap();
    let at = Timestamp::from_second(11).unwrap();
    assert!(local.discover(h.home(), at).unwrap().present());
    assert_eq!(calls(&h, "get"), 1);
    assert_eq!(calls(&h, "stat"), 2);
    let expected = keychain_account(&h.path(".codex"));
    assert!(
        fs::read_to_string(h.path("calls"))
            .unwrap()
            .lines()
            .all(|line| line.ends_with(&expected))
    );
    fs::write(h.path("deny-read"), []).unwrap();
    local.retry_keychain();
    assert!(!local.discover(h.home(), at).unwrap().present());
    fs::remove_file(h.path("deny-read")).unwrap();
    assert!(
        !local
            .discover(h.home(), Timestamp::from_second(600).unwrap())
            .unwrap()
            .present()
    );
    assert_eq!(calls(&h, "get"), 2);
    local.retry_keychain();
    assert!(local.discover(h.home(), at).unwrap().present());
    assert_eq!(calls(&h, "get"), 3);
}
fn rotate_and_refuse(
    h: &TestSandbox,
    local: &Codex,
    trace: &diagnostics::Trace,
) -> Arc<moepie_core::accounts::Library> {
    let db = library(h);
    let mut original = auth("ws-one", "one");
    original["agent_identity"] = json!({"kept":"as is"});
    fs::write(h.path("item"), original.to_string()).unwrap();
    let rows = json!([{"id":"one","user":"first","agent":"codex","auth":original},{"id":"two","user":"second","agent":"codex","on":true,"auth":auth("ws-two","two")}]);
    fs::write(h.path("logins.json"), rows.to_string()).unwrap();
    {
        let _lock = moepie_core::logins::rotation_lock(h.home(), Duration::from_secs(2)).unwrap();
        let old = local.rotation(&db, &key("one"), NOW).unwrap();
        let new = old
            .auth
            .rotated(
                &json!({"access_token":"fresh","refresh_token":"fresh-r"}),
                NOW,
            )
            .unwrap();
        old.persist(local, &db, &new, NOW).unwrap();
    }
    assert!(read(h, "item")["agent_identity"] == original["agent_identity"]);
    assert!(!fs::read(h.path("item")).unwrap().contains(&b'\n'));
    assert_eq!(calls(h, "put"), 1);
    let previous = diagnostics::checkpoint(&db);
    fs::write(h.path("deny-write"), []).unwrap();
    let refusal = local.switch(&db, &key("two"), NOW);
    assert_eq!(refusal, Err(Error::Storage), "{}", trace.summary(h));
    assert_eq!(calls(h, "put"), 2, "{}", trace.summary(h));
    trace.assert_refused(h);
    diagnostics::assert_compensated(&db, previous);
    assert!(read(h, "item")["tokens"]["access_token"] == "fresh");
    assert!(
        !db.saved("codex")
            .unwrap()
            .get(&key("one"))
            .unwrap()
            .login
            .on
    );
    fs::remove_file(h.path("deny-write")).unwrap();
    db
}
#[test]
fn keychain_switch_and_rotation_keep_the_item_and_refused_writes_are_recoverable() {
    let h = home();
    let (local, trace) = diagnostics::observed(&h);
    let db = rotate_and_refuse(&h, &local, &trace);
    trace.verify_switch(&h, &local, &db);
    assert!(!h.path(".codex/auth.json").exists());
    local.forget(&db, &key("two"), NOW).unwrap();
    assert_eq!(read(&h, "item")["tokens"]["access_token"], "fresh");
    local.forget(&db, &key("one"), NOW).unwrap();
    assert!(!h.path("item").exists());
    assert_eq!(calls(&h, "delete"), 1);
}
#[test]
fn keychain_signout_preserves_unconfirmed_fallbacks_without_leaving_recovery_copies() {
    let mut different_access = auth("ws-one", "current");
    different_access["tokens"]["access_token"] = json!("old-access");
    let mut different_refresh = auth("ws-one", "current");
    different_refresh["tokens"]["refresh_token"] = json!("old-refresh");
    for (mode, fallback, denied, success) in [
        (
            "keyring",
            auth("ws-two", "independent").to_string(),
            false,
            true,
        ),
        ("keyring", "{".into(), false, true),
        ("auto", different_access.to_string(), false, false),
        ("auto", different_refresh.to_string(), false, false),
        ("auto", auth("ws-two", "current").to_string(), false, false),
        (
            "auto",
            r#"{"OPENAI_API_KEY":"fixture","auth_mode":"apikey"}"#.into(),
            false,
            false,
        ),
        ("auto", "{}".into(), false, false),
        ("auto", "{".into(), false, false),
        (
            "keyring",
            auth("ws-one", "current").to_string(),
            true,
            false,
        ),
    ] {
        let h = home();
        let local = fixture(&h, mode);
        let current = auth("ws-one", "current");
        fs::write(h.path("item"), current.to_string()).unwrap();
        let file = h.path(".codex/auth.json");
        fs::write(&file, &fallback).unwrap();
        let rows = h.path("logins.json");
        let original =
            json!([{"id":"one","user":"first","agent":"codex","auth":current}]).to_string();
        fs::write(&rows, &original).unwrap();
        if denied {
            fs::write(h.path("deny-delete"), []).unwrap();
        }
        let result = local.forget(&library(&h), &key("one"), NOW);
        if success {
            assert_eq!(result, Ok(()), "{mode}");
            assert!(!h.path("item").exists());
            assert_eq!(read(&h, "logins.json"), json!([]));
        } else {
            assert_eq!(
                result,
                Err(if denied {
                    Error::Storage
                } else {
                    Error::Conflict
                }),
                "{mode}"
            );
            assert_eq!(read(&h, "item"), current);
            assert_eq!(fs::read(&rows).unwrap(), original.as_bytes());
        }
        assert_eq!(fs::read(&file).unwrap(), fallback.as_bytes());
        assert_eq!(calls(&h, "delete"), usize::from(success || denied));
        assert!(!fs::read_dir(h.home()).unwrap().flatten().any(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("codex-recovery-")
        }));
    }
}

#[test]
fn auto_signout_deletes_the_verified_fallback_and_preserves_a_concurrent_change() {
    for (changed, denied) in [(false, false), (true, false), (true, true)] {
        let h = home();
        let local = fixture(&h, "auto");
        let current = auth("ws-one", "current");
        fs::write(h.path("item"), current.to_string()).unwrap();
        put(&h, ".codex", current.clone());
        let rows = h.path("logins.json");
        let original =
            json!([{"id":"one","user":"first","agent":"codex","auth":current}]).to_string();
        fs::write(&rows, &original).unwrap();
        let outside = auth("ws-two", "external");
        if changed {
            fs::write(h.path("concurrent-fallback"), outside.to_string()).unwrap();
        }
        if denied {
            fs::write(h.path("deny-delete"), []).unwrap();
        }
        let result = local.forget(&library(&h), &key("one"), NOW);
        assert_eq!(h.path("item").exists(), denied);
        let copies = fs::read_dir(h.home())
            .unwrap()
            .flatten()
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("codex-recovery-")
            })
            .collect::<Vec<_>>();
        if changed {
            assert_eq!(result, Err(Error::Recovery));
            assert_eq!(read(&h, ".codex/auth.json"), outside);
            assert_eq!(fs::read(rows).unwrap(), original.as_bytes());
            assert_eq!(copies.len(), 1);
            let backup: Value =
                serde_json::from_slice(&fs::read(copies[0].path()).unwrap()).unwrap();
            assert_eq!(backup, current);
        } else {
            assert_eq!(result, Ok(()));
            assert!(!h.path(".codex/auth.json").exists());
            assert_eq!(read(&h, "logins.json"), json!([]));
            assert!(copies.is_empty());
        }
    }
}

#[test]
fn failed_long_create_preserves_auto_fallback_and_does_not_delete_a_concurrent_item() {
    use std::os::unix::fs::PermissionsExt;
    for mode in [
        "refuse-second",
        "changed",
        "delete-refused",
        "second-timeout",
    ] {
        let h = home();
        let local = with_helper(&h, "auto", |program| {
            fs::remove_file(program).unwrap();
            for tool in ["security", "runner"] {
                fs::write(h.path(tool), include_bytes!("../signin_security/tool.py")).unwrap();
                fs::set_permissions(h.path(tool), fs::Permissions::from_mode(0o700)).unwrap();
            }
            let wait = Duration::from_secs(if mode == "second-timeout" { 6 } else { 10 });
            Security::fixture(program, wait, wait)
                .unwrap()
                .with_script(&h.path("runner"))
                .unwrap()
        });
        fs::write(h.path("mode"), mode).unwrap();
        put(&h, ".codex", auth("ws-one", "prior"));
        let next = "long".repeat(1200);
        let outcome = save(&h, &local, &next);
        let history = fs::read_to_string(h.path("events")).unwrap();
        assert!(history.contains("script\ncreate\nscript\nfind\n"));
        assert!(!history.contains("argument"));
        if matches!(mode, "refuse-second" | "second-timeout") {
            assert!(history.contains("script\ncreate\nscript\nfind\ndelete\n"));
            assert!(outcome.is_ok());
            assert!(!h.path("item").exists());
            assert!(read(&h, ".codex/auth.json") == auth("ws-one", &next));
        } else {
            assert!(outcome.is_err());
            assert!(read(&h, ".codex/auth.json") == auth("ws-one", "prior"));
            let left = if mode == "changed" { "other" } else { "{}" };
            assert!(fs::read(h.path("item")).unwrap() == left.as_bytes());
        }
    }
}

#[test]
fn denied_auto_keychain_fallback_does_not_authorize_a_write_or_rotation() {
    let h = home();
    let local = fixture(&h, "auto");
    let db = library(&h);
    let item = auth("ws-saved", "keychain");
    let fallback = auth("ws-file", "fallback");
    let rows = json!([
        {"agent":"codex","id":"saved","user":"saved","auth":auth("ws-saved", "bookmark")},
        {"agent":"codex","id":"file","user":"file","auth":auth("ws-file", "older")}
    ])
    .to_string();
    fs::write(h.path("item"), item.to_string()).unwrap();
    fs::write(h.path("logins.json"), &rows).unwrap();
    put(&h, ".codex", fallback.clone());
    fs::write(h.path("deny-read"), []).unwrap();
    assert_eq!(
        local
            .checkout(&db, &key("file"), NOW)
            .unwrap()
            .auth
            .access()
            .0,
        b"fallback"
    );
    assert!(matches!(
        local.rotation(&db, &key("saved"), NOW),
        Err(Error::Unavailable)
    ));
    assert_eq!(
        local.import_access_only(&db, auth("ws-new", "new").to_string().as_bytes(), NOW),
        Err(Error::Unavailable)
    );
    assert_eq!(read(&h, "item"), item);
    assert_eq!(read(&h, ".codex/auth.json"), fallback);
    assert_eq!(fs::read(h.path("logins.json")).unwrap(), rows.as_bytes());
    assert_eq!(calls(&h, "put"), 0);
    assert_eq!(calls(&h, "delete"), 0);
}

#[test]
fn failed_commit_compensates_only_the_exact_keychain_write() {
    for change in ["none", "original", "external"] {
        let h = home();
        let local = fixture(&h, "keyring");
        let original = auth("ws-one", "old");
        let external = auth("ws-two", "outside");
        let concurrent = json!([{"agent":"codex","id":"other","user":"sibling","auth":external}]);
        fs::write(h.path("concurrent-bookmark"), concurrent.to_string()).unwrap();
        if change != "none" {
            fs::write(h.path("item"), original.to_string()).unwrap();
        }
        if change == "external" {
            fs::write(h.path("concurrent-login"), external.to_string()).unwrap();
        }
        let result = save(&h, &local, "next");
        assert_eq!(
            result,
            Err(if change == "external" {
                Error::Recovery
            } else {
                Error::Conflict
            })
        );
        assert_eq!(read(&h, "logins.json"), concurrent);
        assert!(providers(&h).snapshot().get("codex").is_none());
        let backups = fs::read_dir(h.home())
            .unwrap()
            .flatten()
            .filter(|f| {
                f.file_name()
                    .to_string_lossy()
                    .starts_with("codex-recovery-")
            })
            .collect::<Vec<_>>();
        if change == "external" {
            assert_eq!(read(&h, "item"), external);
            assert_eq!(calls(&h, "put"), 1);
            assert_eq!(backups.len(), 1);
            assert_eq!(
                serde_json::from_slice::<Value>(&fs::read(backups[0].path()).unwrap()).unwrap(),
                auth("ws-one", "next")
            );
        } else {
            assert!(backups.is_empty());
            if change == "original" {
                assert_eq!(read(&h, "item"), original);
                assert_eq!(calls(&h, "put"), 2);
            } else {
                assert!(!h.path("item").exists());
                assert_eq!(calls(&h, "delete"), 1);
            }
        }
    }
}
#[test]
fn auto_falls_back_only_when_missing_and_keeps_uncertain_files_read_only() {
    for case in [
        "missing",
        "denied",
        "unknown",
        "bad",
        "encrypted",
        "ephemeral",
        "read-only",
        "file",
    ] {
        let h = home();
        let local = fixture(
            &h,
            match case {
                "ephemeral" => "ephemeral",
                "file" => "file",
                "encrypted" | "denied" => "keyring",
                _ => "auto",
            },
        );
        if case != "missing" {
            put(&h, ".codex", auth("ws-one", "prior"));
        }
        match case {
            "missing" | "denied" => fs::write(h.path("deny-write"), []).unwrap(),
            "unknown" => {
                fs::write(h.path("item"), auth("ws-two", "two").to_string()).unwrap();
                fs::write(h.path("deny-read"), []).unwrap();
            }
            "bad" => {
                fs::write(h.path(".codex/config.toml"), "cli_auth_credentials_store=[").unwrap()
            }
            "encrypted" | "read-only" => fs::write(
                h.path(".codex/config.toml"),
                format!(
                    "cli_auth_credentials_store='{}'\n[features]\nsecret_auth_storage=true",
                    if case == "encrypted" {
                        "keyring"
                    } else {
                        "auto"
                    }
                ),
            )
            .unwrap(),
            _ => (),
        }
        let view = local.discover(h.home(), NOW).unwrap();
        let logins = view.logins(&[], NOW).unwrap();
        assert_eq!(
            !logins.is_empty(),
            matches!(case, "unknown" | "bad" | "read-only" | "file"),
            "{case}"
        );
        let ok = matches!(case, "file" | "missing");
        assert_eq!(save(&h, &local, "next").is_ok(), ok, "{case}");
        assert_eq!(
            read(&h, ".codex/auth.json"),
            auth("ws-one", if ok { "next" } else { "prior" })
        );
        assert_eq!(h.path("logins.json").exists(), ok);
        if case == "unknown" {
            assert_eq!(read(&h, "item"), auth("ws-two", "two"));
            assert_eq!(calls(&h, "put"), 0);
        }
        if matches!(
            case,
            "file" | "bad" | "ephemeral" | "encrypted" | "read-only"
        ) {
            assert!(!h.path("calls").exists());
        }
    }
}
