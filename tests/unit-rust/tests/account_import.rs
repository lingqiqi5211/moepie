use moepie_cli::{Command, parse::parse};
use moepie_core::{
    accounts::{
        Error,
        import::{self, File, ImportError, Issue, Outcome, Provider, ResultRow},
    },
    clock::Clock,
    gateway_settings::Inputs,
    providers::{ProviderFile, ProviderSettings, ProviderStore},
};
use moepie_unit_tests::{ManualClock, TestSandbox};
use serde_json::{Value, json};
use std::{fs, io, path::Path, sync::Arc};

#[path = "account_import/claude.rs"]
mod claude;

fn sandbox() -> TestSandbox {
    let sandbox = TestSandbox::new();
    ProviderFile::create(&sandbox.path("v2/providers.json")).unwrap();
    sandbox
}

fn time() -> ManualClock {
    ManualClock::at("2026-12-29T00:00:00Z")
}

fn run(
    s: &TestSandbox,
    provider: Provider,
    files: &[File<'_>],
) -> Result<Vec<ResultRow>, ImportError> {
    let result = import::files(s.home(), Arc::new(time()), provider, files)?;
    assert!(!result.provider_not_saved);
    Ok(result.rows)
}

fn jwt(claims: Value) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut payload = String::new();
    for chunk in claims.to_string().as_bytes().chunks(3) {
        let first = chunk[0];
        let second = chunk.get(1).copied().unwrap_or_default();
        let third = chunk.get(2).copied().unwrap_or_default();
        let indexes = [
            first >> 2,
            ((first & 3) << 4) | (second >> 4),
            ((second & 15) << 2) | (third >> 6),
            third & 63,
        ];
        payload.extend(
            indexes[..chunk.len() + 1]
                .iter()
                .map(|index| char::from(ALPHABET[usize::from(*index)])),
        );
    }
    format!("test.{payload}.signature")
}

fn codex_tokens(user: &str, workspace: &str, expires: i64, mark: &str) -> Value {
    json!({
        "account_id": workspace,
        "id_token": jwt(json!({"email":user,"https://api.openai.com/auth": {
            "chatgpt_account_id":workspace,"chatgpt_plan_type":"team"
        }})),
        "access_token": jwt(json!({"exp":expires,"mark":mark})),
        "refresh_token": format!("fixture-refresh-{mark}")
    })
}

const FRESH: i64 = 1_900_000_000;

fn claude_swap(user: &str, org: &str, mark: &str, expires: i64, alias: &str) -> Value {
    json!({"email":user, "uuid":"member", "organizationUuid":org, "alias":alias,
        "config":{"oauthAccount":{"emailAddress":user,"accountUuid":"member","organizationUuid":org}},
        "credentials":{"claudeAiOauth":{"accessToken":format!("fixture-access-{mark}"),
            "refreshToken":format!("fixture-refresh-{mark}"),"expiresAt":expires,
            "scopes":["user:inference"],"subscriptionType":"team"}}})
}

fn saved(s: &TestSandbox) -> Vec<Value> {
    serde_json::from_slice(&fs::read(s.path("logins.json")).unwrap()).unwrap()
}

fn file_text(s: &TestSandbox, name: &str) -> String {
    fs::read_to_string(s.path(name)).unwrap()
}

#[test]
fn codex_exports_report_every_position_and_keep_workspaces_separate() {
    let s = sandbox();
    let first = codex_tokens("team@example.test", "workspace-a", FRESH, "first");
    let second = codex_tokens("team@example.test", "workspace-b", FRESH, "second");
    let third = codex_tokens("third@example.test", "workspace-c", FRESH, "third");
    let native = json!({"OPENAI_API_KEY":null,"tokens":first}).to_string();
    let mut proxy = second.clone();
    proxy["type"] = json!("codex");
    let cockpit =
        json!([proxy, {"type":"codex","refresh_token":"fixture-only"}, first]).to_string();
    let sub2api = json!({"type":"sub2api-data","version":1,"accounts":[
        {"name":"third@example.test","platform":"openai","type":"oauth","credentials":third},
        {"platform":"openai","type":"apikey","credentials":{"api_key":"fixture-key"}},
        {"platform":"anthropic","type":"oauth","credentials":{}},
        {"platform":"openai","type":"oauth","credentials":codex_tokens("old@example.test","old",1,"old")}
    ]}).to_string();
    let rows = run(
        &s,
        Provider::Codex,
        &[
            File::Content(&native),
            File::Content("{fixture-invalid"),
            File::Content(&cockpit),
            File::Unreadable,
            File::Content(&sub2api),
        ],
    )
    .unwrap();
    assert_eq!(
        rows.iter()
            .map(|row| (row.file, row.entry))
            .collect::<Vec<_>>(),
        [
            (1, Some(1)),
            (2, None),
            (3, Some(1)),
            (3, Some(2)),
            (3, Some(3)),
            (4, None),
            (5, Some(1)),
            (5, Some(2)),
            (5, Some(3)),
            (5, Some(4))
        ]
    );
    let expected = [
        None,
        Some(Issue::InvalidJson),
        None,
        Some(Issue::MissingCredential),
        Some(Issue::Duplicate),
        Some(Issue::Unreadable),
        None,
        Some(Issue::ApiKey),
        Some(Issue::WrongProvider),
        Some(Issue::Expired),
    ];
    for (row, issue) in rows.iter().zip(expected) {
        match issue {
            Some(issue) => assert_eq!(row.outcome, Outcome::Refused(issue)),
            None => assert!(matches!(row.outcome, Outcome::Added(_))),
        }
    }
    let records = saved(&s);
    assert_eq!(records.len(), 3);
    assert_ne!(records[0]["id"], records[1]["id"]);
    assert_ne!(records[0]["user"], records[1]["user"]);
    assert!(records.iter().all(
        |row| row["accessOnly"] == true && row["auth"]["tokens"].get("refresh_token").is_none()
    ));
    let before = file_text(&s, "logins.json");
    assert!(matches!(
        run(&s, Provider::Codex, &[File::Content(&native)]).unwrap()[0].outcome,
        Outcome::Exists(_)
    ));
    assert_eq!(file_text(&s, "logins.json"), before);
    assert!(!s.path("logins.json.bak").exists());
}

#[test]
fn codex_offline_import_keeps_subscription_and_workspace_proxy_routes() {
    use moepie_core::logins::proxy::Route;
    use serde_json::value::to_raw_value;

    let s = sandbox();
    let export = |email, workspace| {
        json!({"auth_mode":"chatgpt","tokens":codex_tokens(email, workspace, FRESH, workspace)})
            .to_string()
    };
    let first = export("team@example.test", "workspace-a");
    let sibling = export("sibling@example.test", "workspace-b");
    let seeded = run(
        &s,
        Provider::Codex,
        &[File::Content(&first), File::Content(&sibling)],
    )
    .unwrap();
    assert_eq!(seeded.len(), 2);
    assert!(
        seeded
            .iter()
            .all(|row| matches!(row.outcome, Outcome::Added(_)))
    );
    let original = saved(&s);
    let subscription = "http://127.0.0.1:10001";
    let own = ["http://127.0.0.1:10002", "http://127.0.0.1:10003"];
    let settings = s.path("v2/providers.json");
    let providers = ProviderFile::open(&settings).unwrap();
    let revision = providers.snapshot().get("codex").unwrap().revision();
    let overrides = to_raw_value(&json!({
        (original[0]["user"].as_str().unwrap()):own[0],
        (original[1]["user"].as_str().unwrap()):own[1],
    }))
    .unwrap();
    providers
        .update("codex", &revision, |provider| {
            provider.proxy = Some(subscription.into());
            provider.accounts.insert("accountProxies".into(), overrides);
            Ok(())
        })
        .unwrap();
    let settings_before = fs::read(&settings).unwrap();
    fs::create_dir(s.path(".codex")).unwrap();
    fs::write(s.path(".codex/auth.json"), &first).unwrap();

    let third = export("new@example.test", "workspace-c");
    let fourth = export("team@example.test", "workspace-d");
    let imported = run(
        &s,
        Provider::Codex,
        &[File::Content(&third), File::Content(&fourth)],
    )
    .unwrap();
    assert_eq!(imported.len(), 2);
    let current = saved(&s);
    assert_eq!(current.len(), 4);
    assert_eq!(fs::read(&settings).unwrap(), settings_before);
    assert_eq!(file_text(&s, ".codex/auth.json"), first);
    let providers = ProviderFile::open(&settings).unwrap().snapshot();
    let provider = providers.get("codex").unwrap();
    assert_eq!(provider.proxy.as_deref(), Some(subscription));
    for (record, proxy) in original.iter().zip(own) {
        assert!(current.contains(record));
        assert_eq!(
            Route::choose(provider, record["user"].as_str(), None)
                .unwrap()
                .choice(),
            Some(proxy)
        );
    }
    for (row, expected) in imported.iter().zip(["workspace-c", "workspace-d"]) {
        let Outcome::Added(key) = &row.outcome else {
            panic!("{expected}: {:?}", row.outcome);
        };
        let record = current
            .iter()
            .find(|record| record["id"] == key.id)
            .unwrap();
        assert_eq!(record["auth"]["tokens"]["account_id"], expected);
        assert!(
            original
                .iter()
                .all(|prior| prior["id"] != record["id"] && prior["user"] != record["user"])
        );
        assert_eq!(record["accessOnly"], true);
        assert!(record["auth"]["tokens"].get("refresh_token").is_none());
        assert_eq!(
            Route::choose(provider, record["user"].as_str(), None)
                .unwrap()
                .choice(),
            Some(subscription)
        );
    }
}

fn cli(root: &Path, args: &[&str], ask: impl FnOnce() -> io::Result<String>) -> io::Result<String> {
    let command = parse(args.iter().map(Into::into).collect())
        .map_err(|error| io::Error::other(error.text))?;
    let Command::Management(command) = command.command else {
        panic!("expected management command");
    };
    command.execute_with_prompt(root, time().now(), ask)
}

#[test]
fn cli_import_rejects_unknown_options_before_checking_discovery() {
    let s = sandbox();
    fs::write(s.path("settings.json"), r#"{"noAccountDiscovery":true}"#).unwrap();
    let invalid = cli(s.home(), &["accounts", "import", "cc", "--unknown"], || {
        panic!("invalid arguments must not prompt")
    })
    .unwrap_err();
    assert!(invalid.to_string().contains("Invalid management arguments"));
    assert!(!s.path("logins.json").exists());
}

#[test]
fn cli_import_requires_consent_and_reports_only_selected_files() {
    let s = TestSandbox::new();
    Inputs::initialize(s.home(), Default::default()).unwrap();
    let selected = s.path("selected export.json");
    let bad = s.path("fixture-private-path.json");
    let other = s.path("unselected export.json");
    let export = |email: &str| {
        json!({"email":email,"claudeAiOauth":{
            "accessToken":"fixture-private-access","refreshToken":"fixture-private-refresh"
        }})
        .to_string()
    };
    fs::write(&selected, export("cli@example.test")).unwrap();
    fs::write(&other, export("other@example.test")).unwrap();
    fs::write(&bad, "{fixture-private-malformed").unwrap();
    let original = fs::read(&selected).unwrap();
    let selected_path = selected.to_str().unwrap();
    let bad_path = bad.to_str().unwrap();
    let denied = cli(
        s.home(),
        &["accounts", "import", "claude", selected_path],
        || Ok("n".into()),
    )
    .unwrap_err();
    assert!(denied.to_string().contains("import canceled"));
    assert!(!s.path("logins.json").exists());
    let unused = || panic!("explicit confirmation bypasses the prompt");
    let output = cli(
        s.home(),
        &[
            "accounts",
            "import",
            "claude",
            selected_path,
            bad_path,
            "--yes",
        ],
        unused,
    )
    .unwrap();
    assert!(
        output.contains("File 1, entry 1: added claude/")
            && output.contains("File 2: the export is not valid JSON")
    );
    assert!(!output.contains("fixture-private"));
    let saved = file_text(&s, "logins.json");
    assert!(saved.contains("cli@example.test") && !saved.contains("other@example.test"));
    assert_eq!(fs::read(&selected).unwrap(), original);
    let failure = cli(
        s.home(),
        &["accounts", "import", "cc", bad_path, "-y"],
        unused,
    )
    .unwrap_err();
    assert!(
        failure
            .to_string()
            .contains("File 1: the export is not valid JSON")
    );
    assert!(!failure.to_string().contains("fixture-private"));
    assert!(
        cli(
            s.home(),
            &[
                "accounts",
                "import",
                "claude",
                "--spelling-error",
                selected_path
            ],
            unused
        )
        .is_err()
    );
    assert_eq!(file_text(&s, "logins.json"), saved);
}

#[test]
fn conflicting_codex_identity_is_rejected_before_any_write() {
    let s = sandbox();
    let a = codex_tokens("one@example.test", "a", FRESH, "shared");
    let b = codex_tokens("two@example.test", "b", FRESH, "shared");
    let both = json!([a, b]).to_string();
    let rows = run(&s, Provider::Codex, &[File::Content(&both)]).unwrap();
    assert_eq!(rows.len(), 2);
    assert!(
        rows.iter()
            .all(|row| row.outcome == Outcome::Refused(Issue::IdentityConflict))
    );
    assert!(!s.path("logins.json").exists());
    assert!(
        ProviderFile::open(&s.path("v2/providers.json"))
            .unwrap()
            .snapshot()
            .providers
            .is_empty()
    );
}

#[test]
fn codex_updates_only_an_eligible_saved_access_credential() {
    let s = sandbox();
    let export = |expires, mark| {
        json!({"tokens":codex_tokens("seat@example.test", "workspace", expires, mark)}).to_string()
    };
    let initial = export(FRESH, "initial");
    let response = run(&s, Provider::Codex, &[File::Content(&initial)]).unwrap();
    let Outcome::Added(key) = &response[0].outcome else {
        panic!("expected an added account");
    };
    let mut rows = saved(&s);
    rows[0]["on"] = json!(false);
    rows[0]["custom"] = json!({"preserve": true});
    fs::write(s.path("logins.json"), json!(rows).to_string()).unwrap();
    let before = file_text(&s, "logins.json");
    let older = export(FRESH - 1, "older");
    assert_eq!(
        run(&s, Provider::Codex, &[File::Content(&older)]).unwrap()[0].outcome,
        Outcome::Refused(Issue::SavedSignIn)
    );
    assert_eq!(file_text(&s, "logins.json"), before);
    let change = export(FRESH + 1, "newer");
    assert_eq!(
        run(&s, Provider::Codex, &[File::Content(&change)]).unwrap()[0].outcome,
        Outcome::Updated(key.clone())
    );
    assert_eq!(file_text(&s, "logins.json.bak"), before);
    let mut rows = saved(&s);
    assert_eq!(rows[0]["id"], key.id);
    assert_eq!(rows[0]["on"], false);
    assert_eq!(rows[0]["custom"]["preserve"], true);
    rows[0]["home"] = json!("fixture-bookmark");
    fs::write(s.path("logins.json"), json!(rows).to_string()).unwrap();
    let before = file_text(&s, "logins.json");
    let newer = export(FRESH + 2, "another");
    assert_eq!(
        run(&s, Provider::Codex, &[File::Content(&newer)]).unwrap()[0].outcome,
        Outcome::Refused(Issue::SavedSignIn)
    );
    assert_eq!(file_text(&s, "logins.json"), before);
}

#[test]
fn a_provider_backup_failure_reports_saved_logins_and_retries_without_rewriting_them() {
    let s = sandbox();
    let entry = json!({"tokens":codex_tokens("new@example.test","new",FRESH,"new")}).to_string();
    let backup = s.path("v2/providers.json.bak");
    fs::create_dir(&backup).unwrap();
    let report = import::files(
        s.home(),
        Arc::new(time()),
        Provider::Codex,
        &[File::Content(&entry)],
    )
    .unwrap();
    assert!(report.provider_not_saved);
    let Outcome::Added(key) = &report.rows[0].outcome else {
        panic!("expected the committed account");
    };
    let committed = file_text(&s, "logins.json");
    fs::remove_dir(&backup).unwrap();
    assert_eq!(
        run(&s, Provider::Codex, &[File::Content(&entry)]).unwrap()[0].outcome,
        Outcome::Exists(key.clone())
    );
    assert_eq!(file_text(&s, "logins.json"), committed);
    assert!(!s.path("logins.json.bak").exists());
    assert!(
        ProviderFile::open(&s.path("v2/providers.json"))
            .unwrap()
            .snapshot()
            .get("codex")
            .is_some()
    );
}

#[test]
fn claude_exports_keep_aliases_and_only_replace_an_older_saved_sign_in() {
    let s = sandbox();
    let older = claude_swap("seat@example.test", "org-a", "old", 1000, "Blue Team");
    let swap = json!({"swapVersion":"0.29","version":1,"accounts":[older]}).to_string();
    let sub2api = json!({"accounts":[
        {"platform":"anthropic","type":"oauth","credentials":{"email_address":"seat@example.test",
            "access_token":"fixture-access-b","refresh_token":"fixture-refresh-b","scope":"user:inference user:profile",
            "expires_at":FRESH},"extra":{"account_uuid":"member","org_uuid":"org-b"}},
        {"platform":"anthropic","type":"oauth","credentials":{"email_address":"legacy@example.test",
            "access_token":"fixture-access-legacy","refresh_token":"fixture-refresh-legacy"}},
        {"platform":"anthropic","type":"oauth","credentials":{"email_address":"conflict@example.test"},
            "extra":{"email_address":"different@example.test"}}
    ]}).to_string();
    let encrypted = r#"{"swapVersion":"0.29","version":1,"encrypted":true}"#;
    let wrong_version = r#"{"swapVersion":"0.29","version":2,"accounts":[]}"#;
    let rows = run(
        &s,
        Provider::Claude,
        &[
            File::Content(&swap),
            File::Content(&sub2api),
            File::Content(encrypted),
            File::Content(wrong_version),
        ],
    )
    .unwrap();
    assert!(
        rows[..3]
            .iter()
            .all(|row| matches!(row.outcome, Outcome::Added(_)))
    );
    assert_eq!(rows[3].outcome, Outcome::Refused(Issue::IdentityConflict));
    assert_eq!(rows[4].outcome, Outcome::Refused(Issue::Encrypted));
    assert_eq!(rows[5].outcome, Outcome::Refused(Issue::UnsupportedVersion));
    let Outcome::Added(key) = &rows[0].outcome else {
        unreachable!()
    };
    let records = saved(&s);
    let credential = |refresh: &str| {
        &records
            .iter()
            .find(|row| row["auth"]["claudeAiOauth"]["refreshToken"] == refresh)
            .unwrap()["auth"]["claudeAiOauth"]
    };
    assert_eq!(credential("fixture-refresh-b")["expiresAt"], FRESH * 1000);
    assert_eq!(credential("fixture-refresh-legacy")["expiresAt"], 1);
    assert_eq!(
        credential("fixture-refresh-b")["scopes"],
        json!(["user:inference", "user:profile"])
    );
    let before = file_text(&s, "logins.json");
    let newer = claude_swap("seat@example.test", "org-a", "new", 2000, "Green Team").to_string();
    let update = run(&s, Provider::Claude, &[File::Content(&newer)]).unwrap();
    assert_eq!(&update[0].outcome, &Outcome::Updated(key.clone()));
    assert_eq!(file_text(&s, "logins.json.bak"), before);
    assert!(saved(&s).iter().any(|row| row["id"] == key.id
        && row["auth"]["claudeAiOauth"]["refreshToken"] == "fixture-refresh-new"));
    let kept = file_text(&s, "logins.json");
    let rows = run(
        &s,
        Provider::Claude,
        &[File::Content(&swap), File::Content(&newer)],
    )
    .unwrap();
    assert_eq!(rows[0].outcome, Outcome::Refused(Issue::SavedSignIn));
    assert_eq!(&rows[1].outcome, &Outcome::Exists(key.clone()));
    assert_eq!(file_text(&s, "logins.json"), kept);
    let file = ProviderFile::open(&s.path("v2/providers.json")).unwrap();
    let config = file.snapshot();
    let aliases: Value =
        serde_json::from_str(config.get("claude").unwrap().accounts["accountNames"].get()).unwrap();
    assert_eq!(aliases["seat@example.test · team"], "Blue Team");
    assert!(!aliases.to_string().contains("Green Team"));
}

#[test]
fn corrupt_store_recovers_only_with_a_private_good_backup() {
    let s = sandbox();
    let entry = json!({"tokens":codex_tokens("new@example.test","new",FRESH,"new")}).to_string();
    let path = s.path("logins.json");
    let backup = s.path("logins.json.bak");
    fs::write(&path, b"broken primary").unwrap();
    assert!(matches!(
        run(&s, Provider::Codex, &[File::Content(&entry)]),
        Err(ImportError::Storage(Error::InvalidData))
    ));
    assert_eq!(fs::read(&path).unwrap(), b"broken primary");
    assert!(!backup.exists());
    assert!(
        ProviderFile::open(&s.path("v2/providers.json"))
            .unwrap()
            .snapshot()
            .providers
            .is_empty()
    );
    let old = b"[{\"agent\":\"other\",\"user\":\"before\",\"auth\":{\"private\":\"fixture\"}}]";
    fs::write(&backup, old).unwrap();
    assert!(matches!(
        run(&s, Provider::Codex, &[File::Content(&entry)]).unwrap()[0].outcome,
        Outcome::Added(_)
    ));
    assert_eq!(fs::read(&backup).unwrap(), old);
    assert!(
        file_text(&s, "logins.json").contains(std::str::from_utf8(&old[1..old.len() - 1]).unwrap())
    );
    assert!(fs::read_dir(s.home()).unwrap().any(|entry| {
        fs::read(entry.unwrap().path()).is_ok_and(|bytes| bytes == b"broken primary")
    }));
}

#[test]
fn reserves_named_providers_and_bounds_the_entire_batch_before_writing() {
    let s = sandbox();
    let entry = json!({"tokens":codex_tokens("new@example.test","new",FRESH,"new")}).to_string();
    let count = json!(vec![Value::Null; 200]).to_string();
    assert_eq!(
        run(
            &s,
            Provider::Codex,
            &[File::Content(&entry), File::Content(&count)]
        ),
        Err(ImportError::Limit)
    );
    assert!(!s.path("logins.json").exists());
    let file = ProviderFile::open(&s.path("v2/providers.json")).unwrap();
    let mut relay = ProviderSettings::new("codex");
    relay.endpoints.chat = Some("https://fixture.example.test/v1".into());
    relay.models = vec!["fixture".into()];
    file.insert(relay).unwrap();
    let before = file_text(&s, "v2/providers.json");
    assert_eq!(
        run(&s, Provider::Codex, &[File::Content(&entry)]),
        Err(ImportError::Provider)
    );
    assert_eq!(file_text(&s, "v2/providers.json"), before);
    assert!(!s.path("logins.json").exists());
}
