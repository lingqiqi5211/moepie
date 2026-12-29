#[path = "migrate/support.rs"]
mod support;
use moepie_core::{
    migrate::{Error, Locate, Upgrade},
    plugins::store::{Listing, resolve},
};
use serde_json::{Value, json};
use std::{fs, path::Path};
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
