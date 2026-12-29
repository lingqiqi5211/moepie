#[path = "migrate/retired_review.rs"]
mod review;
#[path = "migrate/support.rs"]
mod support;
use moepie_core::{
    clock::{SystemClock, Timestamp},
    migrate::{Error, Locate, Upgrade},
    plugins::{
        listed::Published,
        projection::Projection,
        rpc::{Account, Provider},
        store::{Listing, resolve},
    },
    providers::{ProviderFile, ProviderStore},
};
use serde_json::{Value, json};
use std::{collections::HashMap, fs, path::Path, sync::Arc};
use support::{Control, sandbox};

const FILES: [&str; 4] = [
    "plugins.json",
    "logins.json",
    "plugin-auth.json",
    "v2/retired-accounts.json",
];
const FACTORY: &str = r#"{ "agent":"factory", "id":"seat-first", "user":"one@example.invalid", "on":true, "first":true, "auth":{"accessToken":"fake-access-one","refreshToken":"fake-refresh-one"} }"#;
const SECOND: &str = r#"{ "agent":"factory", "id":"seat-other", "user":"two@example.invalid", "on":false, "paused":true, "order":2, "auth":{"accessToken":"fake-access-two","refreshToken":"fake-refresh-two"} }"#;
const CURSOR: &str =
    r#"{ "agent":"cursor", "user":"cursor@example.invalid", "on":false, "paused":true }"#;
const GROK: &str =
    r#"{ "agent":"grok", "user":"grok@example.invalid", "on":true, "home":"grok/fixture" }"#;
const GROK_AUTH: &str = r#"{ "grok::fixture": { "key":"fake-grok", "email":"grok@example.invalid", "refresh_token":"fake-grok-refresh" } }"#;

fn put(root: &Path, file: &str, data: impl AsRef<[u8]>) {
    fs::write(root.join(file), data).unwrap();
}

fn raw(root: &Path, file: &str) -> String {
    fs::read_to_string(root.join(file)).unwrap()
}

fn get(root: &Path, file: &str) -> Value {
    serde_json::from_str(&raw(root, file)).unwrap()
}

#[test]
fn retired_aliases_resolve_offline_and_competing_market_entries_stay_ambiguous() {
    assert_eq!(
        resolve("Qoder-CN@0.2.114", None).unwrap(),
        "@magpie-community/opencode-qoder-auth@0.2.114"
    );
    assert_eq!(resolve("npm:cursor", None).unwrap(), "cursor");
    assert!(resolve("unlisted-package", None).is_err());
    let list = [Listing {
        package: "@other/cursor-auth".into(),
        aliases: vec!["cursor".into()],
    }];
    assert!(
        resolve("cursor", Some(&list))
            .unwrap_err()
            .to_string()
            .contains("ambiguous community name")
    );
}

fn set_up(root: &Path) {
    put(root, "settings.json", r#"{"noAccountDiscovery":false}"#);
    put(
        root,
        "providers.json",
        r#"{"providers":[{"id":"factory","name":"Local name","off":true}]}"#,
    );
    put(
        root,
        "logins.json",
        format!("[{FACTORY},\n{SECOND},\n{CURSOR}]\n"),
    );
    put(
        root,
        "plugin-auth.json",
        r#"{ "other-slot":{"type":"api","key":"fake-outside","unknown":9007199254740999}}"#,
    );
    put(
        root,
        "plugins.json",
        r#"{ "plugins":[{"spec":"local-helper","off":true,"options":{"flag":true}}],"config":{"choice":"keep"},"extra":17}"#,
    );
    put(root, "logins.json.bak", "original login backup");
    put(root, "plugin-auth.json.bak", "original auth backup");
    put(root, "plugins.json.bak", "original plugin backup");
}

fn add_grok(root: &Path) {
    fs::create_dir_all(root.join("grok/fixture")).unwrap();
    put(root, "grok/fixture/auth.json", GROK_AUTH);
    put(
        root,
        "logins.json",
        format!("[{FACTORY},{SECOND},{CURSOR},{GROK}]"),
    );
}

fn grok_homes(root: &Path) -> usize {
    fs::read_dir(root.join("v2"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("retired-grok-")
        })
        .count()
}

fn image(root: &Path) -> Vec<Option<Vec<u8>>> {
    FILES
        .iter()
        .map(|file| fs::read(root.join(file)).ok())
        .collect()
}

#[test]
fn upgrades_two_seats_and_preserves_old_controls_and_originals() {
    let (_tmp, env) = sandbox("portable");
    let root = env.locate().unwrap().unwrap();
    set_up(&root);
    let original = image(&root);
    let c = Control::default();
    let job = c.job(&env);
    let preview = job.import_legacy(true).unwrap();
    assert!(preview.contains("2 accounts converted"));
    assert!(preview.contains("Retired cursor: 1 skipped"));
    assert!(!preview.contains("example.invalid"));
    assert!(!preview.contains("fake-"));
    assert_eq!(image(&root), original);
    let result = job.import_legacy(false).unwrap();
    assert!(result.contains("2 accounts converted"));
    assert!(result.contains("Retired cursor: 1 skipped"));
    let logins = raw(&root, "logins.json");
    assert!(logins.contains(FACTORY));
    assert!(logins.contains(SECOND));
    assert!(logins.contains(CURSOR));
    let logins = get(&root, "logins.json");
    assert_eq!(logins[3]["agent"], "plugin:factory");
    assert_eq!(logins[3]["id"], "seat-first");
    assert_eq!(logins[3]["first"], true);
    assert_eq!(logins[4]["on"], false);
    assert_eq!(logins[4]["paused"], true);
    assert_eq!(logins[4]["order"], 2);
    assert!(logins[4].get("auth").is_none());
    let auth = get(&root, "plugin-auth.json");
    assert_eq!(auth["factory"]["access"], "fake-access-one");
    assert_eq!(
        auth[logins[4]["home"].as_str().unwrap()]["access"],
        "fake-access-two"
    );
    assert_eq!(auth["other-slot"]["unknown"], 9007199254740999u64);
    let plugins = get(&root, "plugins.json");
    assert_eq!(plugins["plugins"][0]["off"], true);
    assert_eq!(plugins["config"]["choice"], "keep");
    assert_eq!(
        plugins["prefer"]["factory"],
        "@magpie-community/opencode-factory-auth@0.1.77"
    );
    assert_eq!(
        get(&root, "v2/providers.json")["providers"][0]["enabled"],
        false
    );
    let converted = image(&root);
    assert!(
        !job.import_legacy(false)
            .unwrap()
            .contains("accounts converted")
    );
    assert_eq!(image(&root), converted);
    job.rollback().unwrap();
    assert_eq!(image(&root), original);
    for (file, text) in [
        ("logins.json.bak", "original login backup"),
        ("plugin-auth.json.bak", "original auth backup"),
        ("plugins.json.bak", "original plugin backup"),
    ] {
        assert_eq!(raw(&root, file), text);
    }
}

fn project(root: &Path) -> Arc<Projection> {
    let credentials = get(root, "plugin-auth.json");
    let choices = get(root, "plugins.json");
    let mut published = Published::default();
    for (provider, spec) in choices["prefer"].as_object().unwrap() {
        let accounts = credentials
            .as_object()
            .unwrap()
            .iter()
            .filter_map(|(slot, body)| {
                let same = slot.split('#').next() == Some(provider.as_str());
                same.then(|| Account {
                    key: slot.clone(),
                    binding: format!("fixture-{slot}"),
                    account_id: body["accountId"].as_str().unwrap_or_default().into(),
                    ..Account::default()
                })
            })
            .collect();
        published.providers.push(Provider {
            id: provider.clone(),
            spec: spec.as_str().unwrap().into(),
            accounts,
            ..Provider::default()
        });
    }
    let mut providers = ProviderFile::open(&root.join("v2/providers.json"))
        .unwrap()
        .snapshot();
    Projection::build(
        Arc::new(published),
        (root, Arc::new(SystemClock), Timestamp::now()),
        &mut providers,
        &mut HashMap::new(),
        None,
    )
}

#[test]
fn kiro_key_and_other_retired_seats_use_the_same_provider_generation_as_t1() {
    let normal = r#"{"Providers":[{"id":" KIRO ","key":" fake-kiro "}]}"#;
    for (primary, backup) in [
        (normal.to_owned(), None),
        (
            r#"{"Providers":[{"ID":" KIRO ","KEY":" fake-kiro "}]}"#.into(),
            None,
        ),
        (format!("\u{feff}{normal}"), None),
        ("{incomplete".into(), Some(normal)),
    ] {
        let (_tmp, env) = sandbox("portable");
        let root = env.locate().unwrap().unwrap();
        set_up(&root);
        put(&root, "providers.json", &primary);
        if let Some(backup) = backup {
            put(&root, "providers.json.bak", backup);
        }
        let c = Control::default();
        let job = c.job(&env);
        for check_only in [true, false] {
            let report = job.import_legacy(check_only).unwrap();
            assert!(report.contains("3 accounts converted"), "{report}");
            if backup.is_some() {
                assert_eq!(report.matches("Using providers.json.bak").count(), 1);
            }
        }
        assert_eq!(raw(&root, "providers.json"), primary);
        if let Some(backup) = backup {
            assert_eq!(raw(&root, "providers.json.bak"), backup);
        }
        let auth = get(&root, "plugin-auth.json");
        assert_eq!(auth["kiro"]["key"], "fake-kiro");
        assert_eq!(auth["factory"]["access"], "fake-access-one");
    }
}

#[test]
fn an_existing_plugin_identity_with_new_tokens_occupies_its_original_seat() {
    let (_tmp, env) = sandbox("portable");
    let root = env.locate().unwrap().unwrap();
    set_up(&root);
    put(&root, "providers.json", "{}");
    let existing = r#"{ "type":"oauth", "accountId":"ONE@EXAMPLE.INVALID", "access":"fake-new-a", "refresh":"fake-new-r" }"#;
    put(
        &root,
        "plugin-auth.json",
        format!("{{\"factory\":{existing}}}"),
    );
    let c = Control::default();
    let report = c.job(&env).import_legacy(false).unwrap();
    assert!(
        report.contains("existing plugin seat uses this identity"),
        "{report}"
    );
    assert!(raw(&root, "plugin-auth.json").contains(existing));
    assert_eq!(get(&root, "plugin-auth.json").as_object().unwrap().len(), 2);
    let directory = project(&root);
    let snapshot = directory.accounts().unwrap();
    assert!(!snapshot.unavailable.contains("factory"));
    let seats = &snapshot.accounts["factory"];
    assert_eq!(seats.len(), 2);
    assert!(
        seats
            .iter()
            .any(|s| s.login.user == "ONE@EXAMPLE.INVALID" && s.enabled())
    );
}

#[test]
fn projection_keeps_legacy_primary_and_respects_closed_paused_and_timed_seats() {
    let (_tmp, env) = sandbox("portable");
    let root = env.locate().unwrap().unwrap();
    set_up(&root);
    let mut rows = vec![];
    for (user, flags) in [
        ("standby", json!({})),
        (
            "primary",
            json!({"first":true,"offUntil":"2099-01-01T00:00:00Z"}),
        ),
        ("closed", json!({"on":false})),
        ("paused", json!({"on":true,"paused":true})),
        (
            "timed",
            json!({"on":false,"offUntil":"2099-01-01T00:00:00Z"}),
        ),
        ("enabled", json!({"on":true})),
    ] {
        let mut row =
            json!({"agent":"factory","user":user,"auth":{"accessToken":format!("fixture-{user}")}});
        row.as_object_mut()
            .unwrap()
            .extend(flags.as_object().unwrap().clone());
        rows.push(row);
    }
    rows.extend([
        json!({"agent":"commandcode-plan","user":"single-default","auth":{"apiKey":"fixture-command"}}),
        json!({"agent":"zed","user":"single-closed","on":false,"auth":{"accessToken":"fixture-zed","userId":"zed-user"}}),
        json!({"agent":"workbuddy","user":"primary-paused","first":true,"paused":true,"auth":{"accessToken":"fixture-work","uid":"work-user"}}),
        json!({"agent":"workbuddy-ai","user":"explicit-primary","first":true,"on":false,"auth":{"accessToken":"fixture-work-ai","uid":"work-ai-user"}}),
        json!({"agent":"qoder","user":"single-timed","offUntil":"2099-01-01T00:00:00Z","auth":{"token":"fixture-qoder","uid":"qoder-user"}}),
    ]);
    put(&root, "logins.json", json!(rows).to_string());
    Control::default().job(&env).import_legacy(false).unwrap();
    let directory = project(&root);
    let snapshot = directory.accounts().unwrap();
    assert_eq!(snapshot.accounts["factory"][0].login.user, "primary");
    assert!(snapshot.accounts["factory"][0].login.off_until.is_none());
    for (provider, user, enabled) in [
        ("factory", "primary", true),
        ("factory", "standby", false),
        ("factory", "closed", false),
        ("factory", "paused", false),
        ("factory", "timed", false),
        ("factory", "enabled", true),
        ("commandcode-plan", "single-default", true),
        ("zed", "single-closed", false),
        ("workbuddy", "primary-paused", false),
        ("qoder", "single-timed", false),
        ("workbuddy-ai", "explicit-primary", true),
    ] {
        let seat = snapshot.accounts[provider]
            .iter()
            .find(|s| s.login.user == user)
            .unwrap();
        assert_eq!(seat.login.enabled(), enabled, "{provider}/{user}");
    }
}

#[test]
fn mimo_seats_with_absent_or_empty_cookie_maps_keep_distinct_pass_tokens() {
    let (_tmp, env) = sandbox("portable");
    let root = env.locate().unwrap().unwrap();
    set_up(&root);
    put(&root, "logins.json", json!([
        {"agent":"mimo-app","user":"alpha","on":true,"auth":{"userId":"id-alpha","passToken":"fixture-alpha","base":"https://mimo.invalid"}},
        {"agent":"mimo-app","user":"beta","on":true,"auth":{"userId":"id-beta","passToken":"fixture-beta","base":"https://mimo.invalid","cookies":{}}}
    ]).to_string());
    let report = Control::default().job(&env).import_legacy(false).unwrap();
    assert!(report.contains("2 accounts converted"), "{report}");
    let auth = get(&root, "plugin-auth.json");
    for id in ["alpha", "beta"] {
        let seat = auth
            .as_object()
            .unwrap()
            .values()
            .find(|b| b["accountId"] == format!("id-{id}"))
            .unwrap();
        assert_eq!(seat["access"], "{}");
        let refresh: Value = serde_json::from_str(seat["refresh"].as_str().unwrap()).unwrap();
        assert_eq!(refresh["passToken"], format!("fixture-{id}"));
    }
    let directory = project(&root);
    assert_eq!(directory.accounts().unwrap().accounts["mimo-app"].len(), 2);
}

#[test]
fn repeat_import_does_not_restore_removed_or_signed_out_seats() {
    let (_tmp, env) = sandbox("portable");
    let root = env.locate().unwrap().unwrap();
    set_up(&root);
    put(&root, "logins.json", format!("[{FACTORY},{SECOND}]"));
    let control = Control::default();
    let job = control.job(&env);
    job.import_legacy(false).unwrap();
    put(&root, "logins.json", format!("[{FACTORY},{SECOND}]"));
    put(&root, "plugin-auth.json", "{}");
    assert_eq!(job.import_legacy(false).unwrap(), "Already upgraded.\n");
    assert_eq!(raw(&root, "plugin-auth.json"), "{}");

    let (_tmp, env) = sandbox("portable");
    let root = env.locate().unwrap().unwrap();
    set_up(&root);
    put(&root, "logins.json", format!("[{FACTORY},{SECOND}]"));
    put(
        &root,
        "migrations.json",
        r#"{"factory":{"state":"removed"}}"#,
    );
    let report = Control::default().job(&env).import_legacy(false).unwrap();
    assert!(report.contains("Retired factory: 2 skipped"));
    assert!(!report.contains("accounts converted"));
    assert!(!root.join("v2/retired-accounts.json").exists());
}

#[test]
fn every_retired_id_uses_its_reviewed_credential_contract() {
    let (_tmp, env) = sandbox("portable");
    let root = env.locate().unwrap().unwrap();
    set_up(&root);
    add_grok(&root);
    fs::create_dir_all(root.join("devin/seat/devin")).unwrap();
    put(
        &root,
        "devin/seat/devin/credentials.toml",
        "windsurf_api_key = 'fake-devin'\n",
    );
    put(
        &root,
        "providers.json",
        r#"{"providers":[{"id":"kiro","key":"fake-kiro"}]}"#,
    );
    let mut rows = get(&root, "logins.json").as_array().unwrap().clone();
    rows.push(json!({"agent":"devin","user":"devin@example.invalid","home":"devin/seat"}));
    for (id, auth) in [
        ("commandcode-plan", json!({"apiKey":"fake-cc"})),
        (
            "mimo-app",
            json!({"userId":"mimo", "passToken":"fake-mimo", "base":"https://mimo.invalid", "cookies":{"one":"two"}}),
        ),
        (
            "qoder",
            json!({"token":"fake-qoder", "uid":"qoder", "refresh_token":"fake-refresh", "machine_id":"machine"}),
        ),
        (
            "qoder-cn",
            json!({"token":"fake-qoder-cn", "uid":"qoder-cn"}),
        ),
        (
            "workbuddy",
            json!({"accessToken":"fake-workbuddy", "uid":"workbuddy"}),
        ),
        (
            "workbuddy-ai",
            json!({"accessToken":"fake-workbuddy-ai", "uid":"workbuddy-ai"}),
        ),
        (
            "zcode",
            json!({"apiKey":"fake-zcode", "base":"https://www.bigmodel.cn"}),
        ),
        (
            "zed",
            json!({"accessToken":"fake-zed", "userId":"zed", "organizationId":"org"}),
        ),
    ] {
        rows.push(json!({"agent":id,"user":id,"on":true,"auth":auth}));
    }
    put(&root, "logins.json", json!(rows).to_string());
    let control = Control::default();
    let report = control.job(&env).import_legacy(false).unwrap();
    assert!(report.contains("13 accounts converted"), "{report}");
    assert!(report.contains("Retired cursor: 1 skipped"));
    assert!(!report.contains("fake-"));
    let credentials = get(&root, "plugin-auth.json");
    let plugins = get(&root, "plugins.json");
    for (id, field, value) in [
        ("commandcode-plan", "key", "fake-cc"),
        ("devin", "key", "fake-devin"),
        ("factory", "access", "fake-access-one"),
        ("grok", "access", "fake-grok"),
        ("kiro", "key", "fake-kiro"),
        ("mimo-app", "accountId", "mimo"),
        ("qoder", "machineId", "machine"),
        ("qoder-cn", "access", "fake-qoder-cn"),
        ("workbuddy", "uid", "workbuddy"),
        ("workbuddy-ai", "uid", "workbuddy-ai"),
        ("zcode", "access", "fake-zcode"),
        ("zed", "access", "fake-zed"),
    ] {
        assert_eq!(credentials[id][field], value, "{id}");
        let owner = credentials[id]["__moepiePackage"].as_str().unwrap();
        assert!(plugins["prefer"][id].as_str().unwrap().starts_with(owner));
    }
    assert!(credentials.get("cursor").is_none());
    assert!(plugins["prefer"].get("cursor").is_none());
}

#[test]
fn older_qoder_file_moves_once_and_a_newer_row_keeps_its_token() {
    let original = r#"{ "uid":"qoder-id", "email":"old@example.invalid", "token":"fixture-old", "refresh_token":"fixture-old-r" }"#;
    for fresh_row in [false, true] {
        let (_tmp, env) = sandbox("portable");
        let root = env.locate().unwrap().unwrap();
        set_up(&root);
        put(&root, "qoder.json", original);
        put(
            &root,
            "kiro-auth-token.json",
            r#"{"accessToken":"fixture-unnamed-kiro"}"#,
        );
        if fresh_row {
            put(
                &root,
                "logins.json",
                json!([{
                    "agent":"qoder", "user":"new@example.invalid", "on":true,
                    "auth":{"uid":"qoder-id", "token":"fixture-new", "machine_id":"fixture-device"}
                }])
                .to_string(),
            );
        } else {
            put(&root, "logins.json", "[]");
        }
        let c = Control::default();
        let job = c.job(&env);
        let report = job.import_legacy(false).unwrap();
        assert!(report.contains("1 accounts converted"), "{report}");
        assert!(
            report.contains("kiro-auth-token.json does not identify the account"),
            "{report}"
        );
        let auth = get(&root, "plugin-auth.json");
        assert_eq!(
            auth["qoder"]["access"],
            if fresh_row {
                "fixture-new"
            } else {
                "fixture-old"
            }
        );
        assert!(!auth["qoder"]["machineId"].as_str().unwrap().is_empty());
        assert!(auth.get("kiro").is_none());
        assert_eq!(raw(&root, "qoder.json"), original);
        assert!(
            !job.import_legacy(false)
                .unwrap()
                .contains("accounts converted")
        );
    }
}

#[test]
fn retry_preserves_the_previous_generation_when_staging_space_is_unavailable() {
    let (_tmp, env) = sandbox("portable");
    let root = env.locate().unwrap().unwrap();
    let c = Control::default();
    let job = c.job(&env);
    job.import_legacy(false).unwrap();
    set_up(&root);
    let before = image(&root);
    c.stopped.set(false);
    c.full.set(true);
    assert_eq!(job.import_legacy(false), Err(Error::Space));
    assert!(!c.stopped.get());
    assert_eq!(image(&root), before);
    c.full.set(false);
    assert!(
        job.import_legacy(false)
            .unwrap()
            .contains("2 accounts converted")
    );
}

#[cfg(windows)]
#[test]
fn protected_retired_files_stay_read_only_and_leave_a_retryable_import() {
    let (_tmp, env) = sandbox("portable");
    let root = env.locate().unwrap().unwrap();
    set_up(&root);
    let protected = root.join("plugin-auth.json");
    let writable = fs::metadata(&protected).unwrap().permissions();
    let mut readonly = writable.clone();
    readonly.set_readonly(true);
    fs::set_permissions(&protected, readonly).unwrap();
    let original = image(&root);
    let c = Control::default();
    let job = c.job(&env);
    let outcome = job.import_legacy(false);
    let after = image(&root);
    let still_protected = fs::metadata(&protected).unwrap().permissions().readonly();
    fs::set_permissions(&protected, writable).unwrap();
    let report = outcome.unwrap();
    assert!(report.contains("plugin-auth.json is read-only"), "{report}");
    assert_eq!(after, original);
    assert!(still_protected);
    assert!(
        job.import_legacy(false)
            .unwrap()
            .contains("2 accounts converted")
    );
}

#[test]
fn every_retired_publication_recovers_for_new_and_already_upgraded_roots() {
    for already in [false, true] {
        let checkpoints = [
            "retired.grok.before",
            "retired.grok.after",
            "retired.plugins.before",
            "retired.plugins.after",
            "retired.logins.before",
            "retired.logins.after",
            "retired.auth.before",
            "retired.auth.after",
            "retired.state.before",
            "retired.state.after",
        ];
        let (_baseline, baseline_env) = sandbox("portable");
        let base = baseline_env.locate().unwrap().unwrap();
        let baseline = Control::default();
        if already {
            baseline.job(&baseline_env).import_legacy(false).unwrap();
        }
        baseline.events.borrow_mut().clear();
        set_up(&base);
        add_grok(&base);
        baseline.job(&baseline_env).import_legacy(false).unwrap();
        for checkpoint in checkpoints {
            let (_tmp, env) = sandbox("portable");
            let root = env.locate().unwrap().unwrap();
            if already {
                Control::default().job(&env).import_legacy(false).unwrap();
            }
            set_up(&root);
            add_grok(&root);
            let original = image(&root);
            let c = Control::default();
            c.fail_at.set(
                baseline
                    .events
                    .borrow()
                    .iter()
                    .position(|p| *p == checkpoint)
                    .unwrap()
                    + 1,
            );
            let job = c.job(&env);
            assert_eq!(
                job.import_legacy(false),
                Err(Error::Storage),
                "{checkpoint}, already={already}"
            );
            assert_eq!(image(&root), original, "{checkpoint}, already={already}");
            assert_eq!(root.join("moepie-upgraded.json").exists(), already);
            assert_eq!(grok_homes(&root), 0);
            assert_eq!(raw(&root, "grok/fixture/auth.json"), GROK_AUTH);
            assert!(
                job.import_legacy(false)
                    .unwrap()
                    .contains("3 accounts converted")
            );
            let auth = get(&root, "plugin-auth.json");
            let home = Path::new(auth["grok"]["refresh"].as_str().unwrap());
            assert!(home.starts_with(root.join("v2")));
            assert_eq!(raw(home, "auth.json"), GROK_AUTH);
            put(home, "auth.json", "plugin rotated the sign-in");
            assert_eq!(raw(&root, "grok/fixture/auth.json"), GROK_AUTH);
        }
    }
}

#[test]
fn retired_import_refuses_a_live_write_after_the_freeze() {
    let (_tmp, env) = sandbox("portable");
    let root = env.locate().unwrap().unwrap();
    set_up(&root);
    let path = root.clone();
    let c = Control::default();
    c.hook.replace(Some((
        "verify.providers",
        Box::new(move || {
            put(&path, "logins.json", format!("[{FACTORY}]"));
        }),
    )));
    let job = c.job(&env);
    assert_eq!(job.import_legacy(false), Err(Error::Busy));
    assert_eq!(raw(&root, "logins.json"), format!("[{FACTORY}]"));
    assert!(!root.join("v2/retired-accounts.json").exists());
    assert!(
        job.import_legacy(false)
            .unwrap()
            .contains("1 accounts converted")
    );
}

#[test]
fn next_attempt_converts_only_seats_whose_data_has_become_available() {
    let (_tmp, env) = sandbox("portable");
    let root = env.locate().unwrap().unwrap();
    set_up(&root);
    put(&root, "settings.json", r#"{"noAccountDiscovery":true}"#);
    let logins =
        json!([{ "agent":"kiro", "user":"side", "on":true, "home":root.join("kiro/synthetic") }]);
    put(&root, "logins.json", logins.to_string());
    let c = Control::default();
    let job = c.job(&env);
    assert!(
        job.import_legacy(false)
            .unwrap()
            .contains("discovery is off")
    );
    put(&root, "settings.json", r#"{"noAccountDiscovery":false}"#);
    let report = job.import_legacy(false).unwrap();
    assert!(report.contains("Retired kiro: 1 skipped"));
    fs::create_dir_all(root.join("kiro/synthetic")).unwrap();
    put(
        &root,
        "kiro/synthetic/kiro-auth-token.json",
        r#"{"accessToken":"fake-kiro","refreshToken":"fake-refresh","region":"eu-west-1"}"#,
    );
    assert!(
        job.import_legacy(true)
            .unwrap()
            .contains("1 accounts converted")
    );
    assert!(
        job.import_legacy(false)
            .unwrap()
            .contains("1 accounts converted")
    );
    assert_eq!(
        get(&root, "plugin-auth.json")["kiro"]["access"],
        "fake-kiro"
    );
    assert_eq!(job.import_legacy(false).unwrap(), "Already upgraded.\n");
}
