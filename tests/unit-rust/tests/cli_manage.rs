use moepie_cli::{Command, parse::parse};
use moepie_core::{
    access::{FILE_NAME, KeyStore},
    clock::Timestamp,
    gateway_settings::Inputs,
    providers::{ProviderFile, ProviderSettings, ProviderStore},
    usage::SqliteLedger,
};
use moepie_unit_tests::TestSandbox;
use std::{fs, io, path::Path};

fn fixture() -> TestSandbox {
    let s = TestSandbox::new();
    let root = s.home();
    Inputs::initialize(root, Default::default()).unwrap();
    KeyStore::create(&s.path("v2").join(FILE_NAME)).unwrap();
    SqliteLedger::open(&s.path("v2")).unwrap().close().unwrap();
    s
}
fn now() -> Timestamp {
    "2026-12-25T16:59:00Z".parse().unwrap()
}
fn run(root: &Path, args: &[&str]) -> io::Result<String> {
    let cli = parse(args.iter().map(Into::into).collect()).map_err(|e| io::Error::other(e.text))?;
    let Command::Management(cmd) = cli.command else {
        panic!("not management")
    };
    cmd.execute(root, now())
}
fn invoke(s: &TestSandbox, words: &str) -> String {
    run(s.home(), &words.split_whitespace().collect::<Vec<_>>()).unwrap()
}
fn keys(s: &TestSandbox) -> KeyStore {
    KeyStore::new(s.path("v2").join(FILE_NAME))
}
fn providers(s: &TestSandbox) -> ProviderFile {
    ProviderFile::open(&s.path("v2/providers.json")).unwrap()
}
fn seed(s: &TestSandbox) -> String {
    let mut p = ProviderSettings::new("relay");
    p.endpoints.chat = Some("https://relay.example/v1".into());
    p.models = vec!["a".into(), "b".into()];
    let id = p
        .add_key("synthetic-provider", Some("blue".into()))
        .unwrap();
    providers(s).insert(p).unwrap();
    id
}
#[test]
fn key_specific_model_lists_and_limits_accept_labels_and_stable_ids() {
    let s = fixture();
    let key = seed(&s);
    let out = invoke(&s, "provider account-models relay BLUE a b a");
    assert!(out.contains(&key) && out.contains("a, b") && !out.contains("synthetic"));
    assert!(!out.contains("No provider keys"));
    let state = || providers(&s).snapshot().get("relay").unwrap().keys[0].clone();
    assert_eq!(state().models.unwrap(), ["a", "b"]);
    invoke(&s, &format!("provider account-model relay {key} all"));
    assert_eq!(state().models, None);
    for (word, expected) in [("3", Some(3)), ("off", Some(0)), ("inherit", None)] {
        invoke(&s, &format!("provider account-limit relay blue {word}"));
        assert_eq!(state().max_concurrency, expected);
    }
    let before = fs::read(s.path("v2/providers.json")).unwrap();
    for command in [
        "account-models relay unknown a",
        "account-concurrency relay blue 1001",
        "pool relay --accounts red --for 7d",
        "account-weight relay blue 2",
        "account-cap relay blue 30% --window weekly",
    ] {
        let cmd = format!("provider {command}");
        assert!(run(s.home(), &cmd.split_whitespace().collect::<Vec<_>>()).is_err());
        assert_eq!(fs::read(s.path("v2/providers.json")).unwrap(), before);
    }
}
#[test]
fn parser_hides_private_input_and_never_falls_back() {
    let s = TestSandbox::new();
    for cmd in [
        "gateway-key add x --key synthetic-private --read-only",
        "gateway-key issue --ttl 30m --read-only",
        "gateway-key rotate",
        "gateway-key issuer k yes",
        "gateway-key remove x y",
    ] {
        let err = parse(cmd.split_whitespace().map(Into::into).collect()).unwrap_err();
        assert_eq!(err.code, 1);
        assert!(!err.text.contains("synthetic-private"));
    }
    for cmd in [
        "gateway-key add x --key synthetic-private --help",
        "provider help",
        "import synthetic-private -h",
        "magpie://import?key=synthetic-private --help",
    ] {
        let err = parse(cmd.split_whitespace().map(Into::into).collect()).unwrap_err();
        assert_eq!(err.code, 0);
        assert!(!err.text.contains("synthetic-private"));
        assert!(!err.text.contains("--read-only"));
    }
    assert!(
        run(s.home(), &["gateway-key", "list"])
            .unwrap_err()
            .to_string()
            .contains("serve")
    );
    assert!(!s.path("v2").exists());
    assert!(run(Path::new("relative"), &["providers"]).is_err());
}
#[path = "cli_manage/diagnostics.rs"]
mod diagnostics;
#[path = "cli_manage/groups.rs"]
mod group_commands;
#[path = "cli_manage/keys.rs"]
mod key_commands;
#[path = "cli_manage/models.rs"]
mod model_commands;
#[path = "cli_manage/oidc.rs"]
mod oidc_commands;
#[path = "cli_manage/terminal.rs"]
mod terminal;
#[path = "cli_manage/usage.rs"]
mod usage_commands;

#[test]
fn provider_budget_rejects_amounts_that_cannot_be_enforced() {
    let s = fixture();
    seed(&s);
    let path = s.path("v2/providers.json");
    invoke(&s, "provider budget relay day 1000000");
    let before = fs::read(&path).unwrap();
    for amount in [
        "1000000.00001",
        "999999999",
        "0.00001",
        "0",
        "NaN",
        "inf",
        "-1",
    ] {
        assert!(
            run(s.home(), &["provider", "budget", "relay", "day", amount]).is_err(),
            "{amount}"
        );
        assert_eq!(fs::read(&path).unwrap(), before);
    }
    invoke(&s, "provider budget relay month 0.00005");
    let set = providers(&s).snapshot();
    let rows = serde_json::to_value(&set.providers[0].billing).unwrap();
    assert_eq!(rows["budgets"][0]["usd"], 1_000_000.);
    assert_eq!(rows["budgets"][1]["usd"], 0.0001);
}

#[test]
fn rest_cap_and_at_once_normalize_only_their_keywords() {
    let s = fixture();
    seed(&s);
    let route = || serde_json::to_value(&providers(&s).snapshot().providers[0].routing).unwrap();
    for raw in [" OFF ", "NEVER", "No"] {
        invoke(&s, "provider rest-cap relay 1h");
        let text = run(s.home(), &["provider", "rest-cap", "relay", raw]).unwrap();
        assert!(text.contains("rest-cap off"));
        assert_eq!(route()["restCap"], -1);
    }
    invoke(&s, "provider rest-cap relay DEFAULT");
    assert_eq!(route()["restCap"], 0);
    for raw in [" DEFAULT ", "Plugin"] {
        invoke(&s, "provider accounts-at-once relay 3");
        run(s.home(), &["provider", "at-once", "relay", raw]).unwrap();
        assert!(route().get("maxAccounts").is_none());
    }
    invoke(&s, "provider at-once relay OFF");
    assert_eq!(route()["maxAccounts"], 0);
}

#[test]
fn provider_fields_and_controls_keep_stable_ids_and_reject_partial_edits() {
    let s = fixture();
    let key = seed(&s);
    let store = providers(&s);
    let initial = store.snapshot();
    let old = initial.get("relay").unwrap();
    let cmd = |args: &str| invoke(&s, &format!("provider {args}"));
    for bad in [
        "set relay name=temp id=changed",
        "set relay name=temp unknown=synthetic-private",
        "set relay compaction=native",
        "set relay patience=241s",
        "set relay patience=+",
        "set relay patience=+ms",
        "set relay strategy=manual",
        "set relay search=maybe",
        "set relay balance.method=PUT",
        "set relay project=no",
        "listed relay on",
        "queue relay 10001",
        "at-once relay 1001",
        "rpm relay 10001",
        "first-token relay 601",
        "quota-rest relay 9d",
        "rest-cap relay 59s",
        "budget relay day ¥10",
        "budget relay day",
        "set relay strategy=unexpected",
        "budget relay day -1",
        "auto-include relay re:[",
        "refresh-every relay 2m",
        "models relay -a -b",
        "models relay +c d",
        "models relay -missing",
        "fallback relay unknown/model",
    ] {
        let line = format!("provider {bad}");
        let err = run(s.home(), &line.split_whitespace().collect::<Vec<_>>()).unwrap_err();
        assert!(!err.to_string().contains("synthetic-private"), "{bad}");
        assert_eq!(
            store.reload().unwrap().get("relay").unwrap().revision(),
            old.revision(),
            "{bad}"
        );
    }
    cmd(
        "set relay name=New context=1m context.a=128k header.X-Test=one patience=2m routing=wrr free=yes additional-tools=off codex=on prompt=as-written search=yes ua=agent tag=sample",
    );
    assert!(store.delete("relay", &old.revision()).is_err());
    assert!(!cmd("key relay synthetic-replaced").contains("synthetic-replaced"));
    cmd("models relay +relay/c -a");
    cmd("listed relay no");
    cmd("off relay");
    cmd("queue relay 20 5");
    cmd("rpm relay 33");
    cmd("accounts-at-once relay 2");
    cmd("first-token relay 20s");
    cmd("rest-cap relay off");
    cmd("quota-rest relay until 08:00+08:00");
    cmd("refresh-every relay 1h");
    cmd("auto-include relay abc*");
    cmd("budget relay month $50");
    let set = store.reload().unwrap();
    let row = set.get("relay").unwrap();
    assert_eq!(row.keys[0].id, key);
    assert_eq!(row.keys[0].secret(), "synthetic-replaced");
    assert_eq!(row.models, ["b", "c"]);
    assert_eq!(row.name, "New");
    assert!(!row.enabled);
    assert_eq!(row.options.patience_seconds, 120);
    assert_eq!(row.options.first_token_seconds, 20);
    let v = serde_json::to_value(row).unwrap();
    for (path, want) in [
        ("/routing/maxRPM", "33"),
        ("/routing/maxAccounts", "2"),
        ("/routing/queueLimit", "20"),
        ("/routing/queueWait", "5"),
        ("/routing/restCap", "-1"),
        ("/routing/routing", "\"weight\""),
        ("/billing/budgets/0/usd", "50.0"),
        ("/discovery/contexts/a", "128000"),
        ("/discovery/unlisted", "true"),
        ("/transport/additionalToolsOff", "true"),
        ("/transport/searches", "true"),
    ] {
        assert_eq!(v.pointer(path).unwrap().to_string(), want, "{path}");
    }
    assert!(cmd("set relay prompt=off strategy=rotate").contains("saved"));
    assert!(cmd("set relay strategy=rotate").contains("saved"));
    assert!(invoke(&s, "providers").contains("\toff\t"));
    assert!(invoke(&s, "provider set relay models=c").contains("replaced: 2 → 1"));
    assert!(cmd("on relay").contains("switched on"));
    assert!(!invoke(&s, "providers").contains("synthetic-replaced"));
    cmd("delete relay");
    assert!(store.reload().unwrap().providers.is_empty());
}
#[path = "cli_manage/answers.rs"]
mod answers;
#[path = "cli_manage/claude_shapes.rs"]
mod claude_shapes;
#[path = "cli_manage/picks.rs"]
mod picks;
#[path = "cli_manage/refresh.rs"]
mod refresh;
#[path = "cli_manage/review.rs"]
mod review;
#[path = "catalog/server.rs"]
mod server;
#[path = "cli_manage/streams.rs"]
mod streams;

fn check_provider_probes(s: &TestSandbox) {
    let before = fs::read(s.path("v2/providers.json")).unwrap();
    for args in [
        "test relay --as bogus",
        "test relay --unknown",
        "test relay -x",
        "test relay --as",
        "refresh relay foo",
        "set relay id=other",
        "add Relay bad=1",
    ] {
        let words = format!("provider {args}");
        assert!(run(s.home(), &words.split_whitespace().collect::<Vec<_>>()).is_err());
        assert_eq!(fs::read(s.path("v2/providers.json")).unwrap(), before);
    }
    let err = run(
        s.home(),
        &["provider", "test", "relay", "--as", "claude-code"],
    )
    .unwrap_err();
    // A Chat-only relay fails protocol selection before client features are read.
    assert_eq!(
        err.to_string(),
        "Claude Code tests require a Messages relay with an enabled provider key"
    );
    assert!(!s.path("client-shapes.json").exists());
    let default = invoke(s, "provider test relay");
    assert!(default.contains("✓") && default.contains("alpha"));
    assert_eq!(fs::read(s.path("v2/providers.json")).unwrap(), before);
    let probe = invoke(s, "provider test relay --as=codex alpha");
    assert!(probe.contains("✓") && probe.contains("alpha"));
    let err = run(s.home(), &["provider", "test", "relay", "alpha"]).unwrap_err();
    assert!(!err.to_string().contains("synthetic-injected"));
}

#[tokio::test]
async fn add_fetch_import_and_probe_use_only_the_selected_upstream() {
    let _policy = server::Local;
    let list = r#"{"data":[{"id":"alpha"},{"id":"beta"}]}"#;
    let upstream = server::Server::new([
        server::ok(list),
        server::ok(list),
        server::ok(r#"{"choices":[{"message":{"content":"hi"}}]}"#),
        server::ok("data: {\"choices\":[{\"delta\":{\"content\":\"pong\"}}]}\n\n"),
        server::reply(401, r#"{"error":{"message":"synthetic-injected"}}"#),
        server::ok(r#"{"data":[{"id":"alpha"},{"id":"gamma"}]}"#),
        server::ok(list),
    ])
    .await;
    let base = upstream.base.clone();
    assert!(!base.ends_with(":3425") && !base.ends_with(":3430"));
    tokio::task::spawn_blocking(move || {
        let s = fixture();
        let add = invoke(
            &s,
            &format!("provider add Relay chat={base}/v1 key=synthetic-provider models=alpha,beta"),
        );
        assert!(add.contains("2 models from 127.0.0.1"), "{add}");
        assert!(!add.contains("synthetic-provider"));
        check_provider_probes(&s);
        let Command::Management(refresh) = parse(
            ["provider", "fetch", "relay"]
                .into_iter()
                .map(Into::into)
                .collect(),
        )
        .unwrap()
        .command
        else {
            unreachable!()
        };
        let text = refresh
            .execute(
                s.home(),
                now()
                    .checked_add(std::time::Duration::from_secs(1))
                    .unwrap(),
            )
            .unwrap();
        assert!(text.contains("2 models from 127.0.0.1"));
        assert_eq!(
            providers(&s).snapshot().get("relay").unwrap().models,
            ["alpha"]
        );
        let link = format!(
            "magpie://import?name=Replacement&id=relay&chat={base}/v1&key=synthetic-import"
        );
        let text = run(s.home(), &["import", "-y", &link]).unwrap();
        assert!(text.contains("Replacement") && !text.contains("synthetic-import"));
        assert!(!text.contains("the link has no key"));
        let set = providers(&s).snapshot();
        assert_eq!(set.providers.len(), 1);
        assert_eq!(set.providers[0].keys[0].secret(), "synthetic-import");
    })
    .await
    .unwrap();
    let requests = upstream.finish().await;
    check_relay_requests(&requests);
}

fn check_relay_requests(requests: &[String]) {
    assert_eq!(requests.len(), 7);
    for (i, request) in requests.iter().enumerate() {
        let url = if matches!(i, 2..=4) {
            "post /v1/chat/completions"
        } else {
            "get /v1/models"
        };
        assert!(request.starts_with(url));
        if i == 3 {
            assert!(request.contains("originator: codex_cli_rs"));
            assert!(!request.contains("anthropic-version:"));
        }
        assert!(request.contains(if i == 6 {
            "bearer synthetic-import"
        } else {
            "bearer synthetic-provider"
        }));
    }
}

#[test]
fn auto_include_reports_only_new_matches_beyond_the_default_limit() {
    use moepie_core::{
        catalog::{Live, LiveCache, Model},
        gateway_settings::GatewayFile,
    };
    let s = fixture();
    seed(&s);
    let file = GatewayFile::open(s.home()).unwrap();
    let doc = file.snapshot();
    let mut settings = doc.settings.clone();
    settings.preferences.default_model_limit = Some(1);
    file.replace(&doc.revision(), settings).unwrap();
    let live = Live {
        models: ["alpha", "beta"]
            .map(|id| Model {
                id: id.into(),
                ..Default::default()
            })
            .to_vec(),
        fetched_at: Some(now().to_string()),
        ..Default::default()
    };
    LiveCache::new(&s.path("v2"), "relay").store(live).unwrap();
    invoke(&s, "provider models relay all");
    let result = invoke(&s, "provider auto-include relay beta*");
    assert!(
        result.ends_with("exposed now, as its rules match them: beta\n"),
        "{result}"
    );
    assert_eq!(
        providers(&s).snapshot().get("relay").unwrap().models,
        ["beta", "alpha"]
    );
    assert!(!invoke(&s, "provider auto-include relay beta*").contains("exposed now"));
}

#[test]
fn auto_include_uses_cached_rows_and_does_not_undo_them_on_clear() {
    use moepie_core::catalog::{Discovery, Live, LiveCache, Model};
    let s = fixture();
    seed(&s);
    let live = Live {
        models: ["a", "b", "next-1", "next-2"]
            .map(|id| Model {
                id: id.into(),
                ..Default::default()
            })
            .to_vec(),
        fetched_at: Some(now().to_string()),
        ..Default::default()
    };
    LiveCache::new(&s.path("v2"), "relay").store(live).unwrap();
    assert!(invoke(&s, "provider auto-include relay next-*").contains("exposed now"));
    let store = providers(&s);
    assert_eq!(
        store.snapshot().get("relay").unwrap().models,
        ["next-1", "next-2", "a", "b"]
    );
    assert!(invoke(&s, "provider auto-include relay none").contains("no auto-include rules"));
    invoke(&s, "provider refresh-every relay off");
    let set = store.reload().unwrap();
    let p = set.get("relay").unwrap();
    assert_eq!(p.models, ["next-1", "next-2", "a", "b"]);
    let d = Discovery::read(p).unwrap();
    assert!(d.auto_include.is_empty());
    assert_eq!(d.refresh_every, "");
    assert!(invoke(&s, "provider models relay a").contains("replaced: 4 → 1"));
    assert!(invoke(&s, "provider models relay a b").contains("replaced: 1 → 2"));
    let changed = invoke(&s, "provider models relay a");
    assert!(changed.contains("- b\n") && changed.contains("+<model>"));
    let hidden = invoke(&s, "provider relay");
    assert!(hidden.contains("not picked") && !hidden.contains("best in family"));
    assert!(hidden.contains("+<model>") && hidden.contains("✓ a"));
    invoke(&s, "provider models relay best");
    let d = Discovery::read(store.reload().unwrap().get("relay").unwrap()).unwrap();
    assert!(d.best_in_family && !d.no_models);
    invoke(&s, "provider models relay all");
    invoke(&s, "provider models relay +custom");
    let selected = store.reload().unwrap();
    let picks = &selected.get("relay").unwrap().models;
    assert!(picks.iter().any(|m| m == "a") && picks.iter().any(|m| m == "custom"));
    invoke(&s, "provider models relay none");
    let d = Discovery::read(store.reload().unwrap().get("relay").unwrap()).unwrap();
    assert!(!d.best_in_family && d.no_models);
}

#[test]
fn icons_wait_for_validation_and_unreadable_files_stay_intact() {
    let s = fixture();
    seed(&s);
    let pic = s.path("local");
    fs::write(&pic, b"<svg></svg>").unwrap();
    let path = pic.to_str().unwrap();
    assert!(
        run(
            s.home(),
            &["provider", "set", "relay", &format!("icon={path}"), "bad=1"]
        )
        .is_err()
    );
    assert!(!s.path("v2/icons").exists());
    run(s.home(), &["provider", "icon", "relay", path]).unwrap();
    let set = providers(&s).snapshot();
    let icon: String =
        serde_json::from_str(set.get("relay").unwrap().display["icon"].get()).unwrap();
    let filename = icon.strip_prefix("file:").unwrap();
    assert!(filename.ends_with(".svg"));
    assert_eq!(
        fs::read(s.path("v2/icons").join(filename)).unwrap(),
        b"<svg></svg>"
    );
    let saved = fs::read(s.path("v2/providers.json")).unwrap();
    for invalid in [
        "file:../providers.json",
        "file:",
        "file:deadbeef.png",
        "file:0123456789abcdef.jpeg",
        "file:0123456789abcdeF.svg",
        "file:0123456789abcdef.png/../../other",
    ] {
        assert!(run(s.home(), &["provider", "icon", "relay", invalid]).is_err());
        assert!(
            run(
                s.home(),
                &["provider", "set", "relay", &format!("icon={invalid}")]
            )
            .is_err()
        );
        assert_eq!(fs::read(s.path("v2/providers.json")).unwrap(), saved);
    }
    run(s.home(), &["provider", "icon", "relay", &icon]).unwrap();
    assert_eq!(
        providers(&s).snapshot().get("relay").unwrap().display["icon"].get(),
        serde_json::to_string(&icon).unwrap()
    );
    for bad in [vec![], b"bad".to_vec(), vec![0; 1048577]] {
        fs::write(&pic, bad).unwrap();
        assert!(run(s.home(), &["provider", "icon", "relay", path]).is_err());
    }
    run(s.home(), &["provider", "icon", "relay", ""]).unwrap();
    assert_eq!(
        providers(&s).snapshot().get("relay").unwrap().display["icon"].get(),
        "\"generic\""
    );
    fs::write(s.path("v2/providers.json"), b"broken synthetic-private").unwrap();
    let err = run(s.home(), &["providers"]).unwrap_err();
    assert!(!err.to_string().contains("synthetic-private"));
    assert_eq!(
        fs::read(s.path("v2/providers.json")).unwrap(),
        b"broken synthetic-private"
    );
}

#[test]
fn provider_options_survive_one_edit_and_reset_without_wiping_other_fields() {
    let s = fixture();
    seed(&s);
    let cmd = |args: &str| invoke(&s, &format!("provider set relay {args}"));
    cmd(
        "responses=https://relay.example/v1 compaction=native header.X-Request=abc access.secret=synthetic-secret balance.token=synthetic-token balance.method=post ua=pass prompt=on codex=as-sent context=2m strategy=plugin/Algo",
    );
    let store = providers(&s);
    let set = store.snapshot();
    let p = set.get("relay").unwrap();
    assert!(p.options.pass_user_agent && p.options.native_compaction);
    let v = serde_json::to_value(p).unwrap();
    assert_eq!(v["routing"]["routing"], "plugin/Algo");
    assert_eq!(v["accounts"]["balanceMethod"], "POST");
    assert_eq!(v["transport"]["codexAsSent"], true);
    assert_eq!(v["transport"]["promptAsWritten"], true);
    assert_eq!(v["discovery"]["contexts"]["*"], 2_000_000);
    let out = invoke(&s, "provider relay");
    assert!(out.contains("Key\t••••\n") && !out.contains("project not set"));
    assert!(!out.contains("synthetic-secret") && !out.contains("synthetic-token"));
    cmd("codex=off prompt=as-written");
    let options = serde_json::to_value(store.reload().unwrap().get("relay").unwrap()).unwrap();
    assert_eq!(options["transport"]["codexAsSent"], false);
    assert_eq!(options["transport"]["promptAsWritten"], true);
    cmd(
        "context= header.x-request= compaction=magpie user-agent=default prompt=off codex=off additional-tools=default balance.method=get",
    );
    let set = store.reload().unwrap();
    let p = set.get("relay").unwrap();
    assert!(!p.options.pass_user_agent && !p.options.native_compaction);
    assert!(p.headers.is_empty());
    let v = serde_json::to_value(p).unwrap();
    assert_eq!(v["discovery"]["contexts"], serde_json::json!({}));
    assert_eq!(v["accounts"]["balanceMethod"], "");
    assert_eq!(v["accounts"]["secretAccessKey"], "synthetic-secret");
    assert_eq!(v["transport"]["additionalTools"], false);
    assert_eq!(v["transport"]["additionalToolsOff"], false);
    let err = run(s.home(), &["provider", "budget", "relay", "day", "10cny"]).unwrap_err();
    assert!(err.to_string().contains("USD"));
    assert!(invoke(&s, "provider budgets relay").contains("no budget"));
    assert!(invoke(&s, "provider budget relay day 5").contains("$5.00 today"));
    assert!(invoke(&s, "provider budget relay month $10").contains("$10.00 this month"));
    assert!(!invoke(&s, "provider budget relay month off").contains("this month"));
}

#[test]
fn vertex_and_local_addresses_do_not_expose_credential_files() {
    let s = fixture();
    let store = providers(&s);
    let mut v = ProviderSettings::from_preset("google-vertex", None).unwrap();
    v.discovery.insert(
        "vertex".into(),
        serde_json::value::to_raw_value(&serde_json::json!({"project":"my-project"})).unwrap(),
    );
    store.insert(v).unwrap();
    let cmd = |args: &str| invoke(&s, &format!("provider {args}"));
    let presets = invoke(&s, "presets");
    let hints: Vec<_> = presets
        .lines()
        .filter(|line| line.contains("provider add google-vertex project="))
        .collect();
    assert_eq!(hints.len(), 1);
    assert!(hints[0].starts_with("google-vertex\t"));
    assert!(cmd("google-vertex").contains("Key\tGoogle credentials\n"));
    assert!(cmd("google-vertex").contains("project my-project"));
    assert!(cmd("google-vertex").contains("Application Default Credentials"));
    cmd("set google-vertex location=us credentials=synthetic-file");
    let p = store
        .reload()
        .unwrap()
        .get("google-vertex")
        .unwrap()
        .vertex()
        .unwrap()
        .unwrap();
    assert_eq!(p.location, "us");
    assert!(Path::new(&p.credentials).is_absolute());
    assert!(cmd("google-vertex").contains("signs with credentials file"));
    assert!(!cmd("google-vertex").contains("synthetic-file"));
    for field in [
        "key=synthetic-value",
        "url=https://relay.example",
        "region=mars",
    ] {
        assert!(run(s.home(), &["provider", "set", "google-vertex", field]).is_err());
    }
    store
        .insert(ProviderSettings::from_preset("lmstudio", None).unwrap())
        .unwrap();
    cmd("set lmstudio address=127.0.0.1:9");
    assert_eq!(
        store
            .reload()
            .unwrap()
            .get("lmstudio")
            .unwrap()
            .endpoints
            .chat
            .as_deref(),
        Some("http://127.0.0.1:9/v1")
    );
    cmd("set lmstudio address=");
    assert_eq!(
        store
            .reload()
            .unwrap()
            .get("lmstudio")
            .unwrap()
            .endpoints
            .chat
            .as_deref(),
        Some("http://localhost:1234/v1")
    );
}

#[test]
fn provider_timing_and_decision_fields() {
    let s = fixture();
    seed(&s);
    let cmd = |args: &str| invoke(&s, &format!("provider {args}"));
    for (raw, want) in [
        ("7d", "7 days"),
        ("6h", "6 hours"),
        ("1h30m", "90 minutes"),
        ("1", "1 minute"),
        ("default", "default"),
        ("until 08:00+08:00", "until 08:00+08:00"),
    ] {
        assert!(cmd(&format!("quota-rest relay {raw}")).contains(want));
        assert!(cmd("quota-rest relay").contains(want));
    }
    assert!(cmd("rest-cap relay off").contains("off"));
    assert!(cmd("rest-cap relay default").contains("default"));
    assert!(cmd("queue relay 5 123").contains("wait 123s"));
    assert!(cmd("at-once relay default").contains("default"));
    assert!(cmd("first-token relay off").contains("0s"));
    assert!(cmd("refresh-every relay 6h").contains("6h"));
    assert!(cmd("refresh-every relay off").contains("only when asked"));
    cmd("set relay decide=https://{WorkspaceId}.example/v1 workspace=ws-1");
    let store = providers(&s);
    assert_eq!(
        store.snapshot().get("relay").unwrap().decide.as_deref(),
        Some("https://ws-1.example/v1")
    );
    assert!(run(s.home(), &["provider", "set", "relay", "workspace=ws-2"]).is_err());
    assert!(cmd("fallback relay none").contains("has no fallback"));
    assert!(cmd("fallback relay relay/b").contains("falls back to relay/b"));
    assert!(cmd("fallback relay").contains("falls back to relay/b"));
    assert!(cmd("off relay").contains("switched off"));
    assert!(cmd("relay").contains("switched off"));
}

#[test]
fn effective_refresh_period_uses_opencode_defaults_and_explicit_overrides() {
    let s = fixture();
    let mut p = ProviderSettings::from_preset("opencode-zen", None).unwrap();
    p.add_key("synthetic-zen", None).unwrap();
    providers(&s).insert(p).unwrap();
    let cmd = "provider refresh-every opencode-zen";
    assert!(invoke(&s, cmd).ends_with(" 6h\n"));
    invoke(&s, &format!("{cmd} 30m"));
    assert!(invoke(&s, cmd).ends_with(" 30m\n"));
}

#[tokio::test]
async fn remote_add_keeps_the_provider_on_fetch_failure() {
    let upstream =
        server::Server::new([server::reply(403, r#"{"error":"synthetic-no-echo"}"#)]).await;
    let url = upstream.base.clone();
    assert!(!url.ends_with(":3425") && !url.ends_with(":3430"));
    tokio::task::spawn_blocking(move || {
        let s = fixture();
        let out = invoke(
            &s,
            &format!("provider add remote-magpie synthetic-remote url={url} id=office"),
        );
        assert!(
            out.contains("no models exposed yet") && out.contains("Provider saved"),
            "{out}"
        );
        assert!(!out.contains("synthetic-") && !out.contains("classifier="));
        assert!(providers(&s).snapshot().get("office").unwrap().is_remote());
        assert!(invoke(&s, "provider refresh-every office").contains("10m"));
        invoke(&s, "provider refresh-every office off");
        assert!(invoke(&s, "provider refresh-every office").contains("only when asked"));
        let set = providers(&s).snapshot();
        assert_eq!(
            moepie_core::catalog::Discovery::read(set.get("office").unwrap())
                .unwrap()
                .refresh_every,
            "off"
        );
    })
    .await
    .unwrap();
    let requests = upstream.finish().await;
    assert_eq!(requests.len(), 1);
    assert!(requests[0].starts_with("get /v1/models"));
}

#[test]
fn importing_requires_confirmation_before_network_or_files() {
    let s = fixture();
    let path = s.path("v2/providers.json");
    let bytes = fs::read(&path).unwrap();
    let socket = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
    assert!(!matches!(socket.local_addr().unwrap().port(), 3425 | 3430));
    socket.set_nonblocking(true).unwrap();
    let link = format!(
        "magpie://import?name=Relay&chat=http://{}/v1&key=synthetic-import",
        socket.local_addr().unwrap()
    );
    for args in [
        vec!["import", &link, "-y", "--help"],
        vec!["import", &link, "--wrong"],
        vec![
            "provider",
            "add",
            "Relay",
            &format!("chat=http://{}", socket.local_addr().unwrap()),
            "unknown=1",
        ],
    ] {
        assert!(run(s.home(), &args).is_err());
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert_eq!(
            socket.accept().unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
    }
}
