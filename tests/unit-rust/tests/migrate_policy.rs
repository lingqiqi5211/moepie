//! All locations, host operations and credentials are synthetic. No listener.
use moepie_core::{
    access::{Denied, KeyStore},
    clock::{Clock, Timestamp},
    migrate::*,
    usage::{Filter, Ledger, SqliteLedger},
};
use moepie_server::live::Runtime;
use serde_json::json;
use std::{fs, path::Path, sync::Arc};
#[path = "migrate/policy_diff.rs"]
mod comparison;
#[path = "migrate/policy_fix.rs"]
mod fixes;
#[path = "migrate/policy_items.rs"]
mod items;
#[path = "migrate/policy_oidc.rs"]
mod oidc_rules;
#[path = "migrate/policy_recovery.rs"]
mod recovery;
#[path = "migrate/support.rs"]
mod support;
use support::*;

struct Fixed;
impl Clock for Fixed {
    fn now(&self) -> Timestamp {
        "2026-01-02T00:00:00Z".parse().unwrap()
    }
}
fn standard<'a>(c: &'a Control, env: &'a Environment) -> Migration<'a> {
    Migration {
        steps: standard_steps(),
        ..c.job(env)
    }
}
fn keyring(root: &Path) -> KeyStore {
    KeyStore::new(root.join("v2/gateway-keys.json"))
}
const SETTINGS: &str = r#"{ "port": 5200, "lan":true, "allowIPs":["192.0.2.0/24"],"corsOrigins":["https://example.invalid"],
 "proxy":"direct","retryAfterCap":0,"refusalRetries":2,"groupFirstToken":13,"groupPatience":6,"groupSink":true,
 "classifyTimeout":21,"memberModel":true,"noLoopGuard":true,"fallback":["group/main"],"busyLoad":95,
 "hiddenModels":{"east":["hidden"]},"modelIDs":{"east/a":"aa"},"modelPrices":{"east/a":{"input":2}},
 "redact":true,"redactWords":["synthetic-private"], "tlsCert":"do-not-open", "extra" : 1.20e-2 }"#;
const GROUPS: &str = r#"{"providers":[{"id":"east","key":"synthetic-provider","chat":"https://example.invalid/v1","models":["a","b"]},{"id":"west","off":true}],
 "groups":[{"id":"main","members":["group/sub","west/m","missing/m"],"name":"Main","routing":"order","patience":9,"weights":{"group/sub":3}},
 {"id":"sub","members":["east/b","east/a"],"rules":[{"use":"east/a","images":true}]},
 {"id":"cycle","members":["group/cycle"]},{"id":"other","name":"main","members":["east/a"]},
 {"id":"bad","members":["east/a"],"rules":[{"use":"east/b","images":true}]},
 {"id":"sub","members":["east/a"]}, {"id":"future","unknown":true}],
 "groupOrder":["sub","main"],"autoGroupSkip":["auto-b"],"noAutoGroups":true}"#;
const KEYS: &str = r#"[{"id":"owner","name":"One","secret":"synthetic-owner","issues":true,"quotas":true,"models":["east/*"],"accounts":["east/f554c0039f"],"limit":{"period":"day","cost":0.75,"cacheReads":true}},
 {"id":"child","issuer":"owner","expires":"2034-01-01T00:00:00Z","secret":"synthetic-child","models":["east/b"],"browser":true,"limit":{"tokens":25,"period":"week"},"moreLimits":[{"period":"hours","hours":3,"tokens":20,"since":"2026-01-01T00:00:00Z"}]},
 {"id":"expired","secret":"synthetic-expired","expires":"2025-01-01T00:00:00Z"},
 {"id":"bad","secret":"synthetic-custom","limit":{"tokens":10,"future":true}}]"#;
fn sample(root: &Path) {
    for (name, text) in [
        ("providers", GROUPS),
        ("settings", SETTINGS),
        ("caller-keys", KEYS),
    ] {
        fs::write(root.join(format!("{name}.json")), text).unwrap();
    }
    fs::write(root.join("usage.jsonl"),"{\"t\":\"2026-01-01T23:00:00Z\",\"callerKeyId\":\"child\",\"callerIssuerId\":\"owner\",\"in\":17}\n").unwrap();
}
#[test]
fn hidden_auto_marker_and_offline_overrides_survive() {
    let (_tmp, env) = sandbox("docker");
    let root = env.locate().unwrap().unwrap();
    fs::write(root.join("providers.json"), r#"{"autoGroupSkip":["west"],"groups":[{"id":"auto-a","hidden":true},{"id":"pool","members":["gone/a","east/b","east/transient"],"off":["gone/a"],"weights":{"gone/a":8},"match":["east/t*"],"matched":["east/transient"],"placed":["east/b","gone/a"]}]}"#).unwrap();
    let report = standard(&Control::default(), &env)
        .import_legacy(false)
        .unwrap();
    let config = moepie_core::routes::groups::GroupFile::open(&root.join("v2/groups.json"))
        .unwrap()
        .snapshot();
    assert!(
        config.groups[0].hidden && !config.groups[0].disabled,
        "{report}"
    );
    assert_eq!(config.auto_group_skip, ["west"]);
    let pool = &config.groups[1];
    assert_eq!(pool.members, ["gone/a", "east/b"], "{report}");
    assert_eq!(pool.placed, ["east/b", "gone/a"]);
    assert_eq!(pool.weights["gone/a"], 8);
    assert_eq!(pool.off, ["gone/a"]);
}

#[test]
fn missing_directories_and_guard_aliases_fail_closed() {
    let (_tmp, env) = sandbox("standard");
    let root = env.locate().unwrap().unwrap();
    let step = standard_steps()[0];
    assert_eq!(step.check(&root.join("absent")), Err(Error::Environment));
    assert_eq!(
        step.install(&root, &root.join("absent")),
        Err(Error::Environment)
    );
    assert_eq!(step.verify(&root.join("absent")), Err(Error::Environment));
    fs::write(
        root.join("settings.json"),
        r#"{"lan":true,"allowIPs":["192.0.2.1"],"AllowIPs":[]}"#,
    )
    .unwrap();
    let before = image(&root);
    assert_eq!(step.check(&root), Err(Error::Config("settings.json")));
    assert_eq!(image(&root), before);
    fs::write(root.join("settings.json"),r#"{"LAN":true,"ALLOWIPS":["192.0.2.1"],"port":80,"classifyTimeout":99,"groupFirstToken":-8,"groupPatience":390,"zenFree":true,"preferences":{"plainNames":true}}"#).unwrap();
    let report = standard(&Control::default(), &env)
        .import_legacy(false)
        .unwrap();
    assert!(report.contains("Invalid port"));
    let settings = json(root.join("v2/gateway.json"));
    let s = &settings["settings"];
    assert_eq!(s["lan"], true);
    assert_eq!(s["allowIPs"], json!(["192.0.2.1"]));
    assert_eq!(s["port"], 0);
    assert_eq!(s["groupFirstToken"], 0);
    assert_eq!(s["groupPatience"], 240);
    assert_eq!(s["classifyTimeout"], 60);
    assert_eq!(s["preferences"]["plainNames"], false);
    assert!(s.get("zenFree").is_none());
}

#[test]
fn claude_print_mode_requires_the_explicit_legacy_switch() {
    for (mut old, print) in [
        (json!({}), false),
        (
            json!({"claudePrintMode":false,"claudeTUIOnly":false}),
            false,
        ),
        (json!({"claudePrintMode":false,"claudeTUIOnly":true}), false),
        (json!({"claudePrintMode":true}), true),
        (json!({"claudePrintMode":true,"claudeTUIOnly":true}), true),
        (json!({"claudePrintMode":null}), false),
    ] {
        let (_tmp, env) = sandbox("standard");
        let root = env.locate().unwrap().unwrap();
        old["noLoopGuard"] = json!(true);
        old["claudeRunsMost"] = json!(3);
        let raw = old.to_string();
        let settings = root.join("settings.json");
        fs::write(&settings, &raw).unwrap();
        standard(&Control::default(), &env)
            .import_legacy(false)
            .unwrap();
        let gateway = json(root.join("v2/gateway.json"));
        assert_eq!(gateway["settings"]["claudePrintMode"], print, "{old}");
        assert!(gateway["settings"].get("claudeTUIOnly").is_none());
        assert_eq!(gateway["settings"]["noLoopGuard"], true);
        assert_eq!(fs::read(settings).unwrap(), raw.as_bytes());
    }
}

#[test]
fn claude_runs_limit_keeps_the_legacy_override() {
    for (old, expected) in [
        (json!({}), 0),
        (json!({"claudeRunsMost":null}), 0),
        (json!({"claudeRunsMost":0}), 0),
        (json!({"claudeRunsMost":-1}), -1),
        (json!({"claudeRunsMost":3}), 3),
    ] {
        let (_tmp, env) = sandbox("standard");
        let root = env.locate().unwrap().unwrap();
        let raw = old.to_string();
        let settings = root.join("settings.json");
        fs::write(&settings, &raw).unwrap();
        standard(&Control::default(), &env)
            .import_legacy(false)
            .unwrap();
        let gateway = json(root.join("v2/gateway.json"));
        assert_eq!(gateway["settings"]["claudeRunsMost"], expected, "{old}");
        assert_eq!(fs::read(settings).unwrap(), raw.as_bytes());
    }
}

#[test]
fn all_catalog_preferences_and_private_settings_keep_their_boundaries() {
    let (_tmp, env) = sandbox("standard");
    let root = env.locate().unwrap().unwrap();
    let prefs = json!({
        "defaultModelLimit":8,"visible":{"agent":["east"]},"hiddenModels":{"east":["x"]},
        "disabledModels":["east/y"],"pickedModels":{"agent":["east/x"]},"ownModelsHidden":["east/m"],
        "orderedModels":{"agent":["east/x"]},"agentEfforts":{"agent":"high"},
        "fastPicks":{"east":["x"]},"ultraPicks":{"east":["y"]},"modelNames":{"east/x":"Example"},
        "usageAliases":{"x":"summary-x"},
        "modelEfforts":{"east/x":["high"]},"modelReasonless":{"east/m":true},"modelImages":{"east/x":false},
        "modelPrices":{"east/x":{"input":5,"output":8}},"modelOutputs":{"east/x":500},
        "modelCompacts":{"east/x":100},"modelWires":{"east/x":"alias"},"modelIDs":{"east/x":"upstream"},
        "modelAPIs":{"east/x":"responses"},"modelSameAs":{"east/x":"other"},"modelKinds":{"east/m":"image"},
        "plainNames":true,"plainOwnNames":true,"idNames":true,"providerFirst":true,
        "agentSuffix":{"agent":"suffix"},"bareModelIDs":true,"compactAt":600,"fullContext":true,
        "usageAliases":{"alpha":"beta"}
    });
    let mut old = prefs.clone();
    let private = json!({"proxyCustom":"synthetic-private","tlsCert":"synthetic-cert","tlsKey":"synthetic-key",
        "redact":true,"redactActions":{"mail":"mask"},"redactWords":["synthetic-word"],"redactAllow":["synthetic-allow"],
        "redactModel":"synthetic-model","otel":{"example":true},"custom":{"nested":[null,1]}});
    old.as_object_mut()
        .unwrap()
        .extend(private.as_object().unwrap().clone());
    let text = serde_json::to_string_pretty(&old).unwrap();
    fs::write(root.join("settings.json"), &text).unwrap();
    let report = standard(&Control::default(), &env)
        .import_legacy(false)
        .unwrap();
    assert!(report.contains("Privacy") && !report.contains("synthetic"));
    assert_eq!(
        fs::read_to_string(root.join("settings.json")).unwrap(),
        text
    );
    let gateway = json(root.join("v2/gateway.json"));
    assert_eq!(gateway["settings"]["preferences"], prefs);
    for key in private.as_object().unwrap().keys() {
        assert!(gateway["settings"].get(key).is_none());
    }
    assert!(!root.join("v2/disabled").exists());
}

fn migrated_usage(root: &Path) -> String {
    let cli = moepie_cli::parse::parse(vec!["usage".into(), "all".into()]).unwrap();
    let moepie_cli::Command::Management(cmd) = cli.command else {
        panic!("expected the usage command")
    };
    cmd.execute(root, Fixed.now()).unwrap()
}

// The two calls are distinguishable even when one disappears behind a clear.
const CALLS: &str = r#"{"t":"2026-01-01T23:00:00Z","provider":"east","model":"alpha","in":11}
{"t":"2026-01-01T23:15:00Z","provider":"east","model":"beta","in":17}
"#;

#[test]
fn legacy_usage_aliases_merge_imported_calls() {
    // 0.1.17 wrote this after `model alias alpha beta` and `model alias beta merged`.
    let settings = r#"{
  "theme": "system",
  "lang": "system",
  "tray": "panel",
  "currency": "usd",
  "dockSettled": true,
  "otel": {},
  "updateEvery": 360,
  "trayUsageEvery": 3,
  "textSize": 110,
  "usageAliases": {
    "alpha": "beta",
    "beta": "merged"
  }
}
"#;
    let (_tmp, env) = sandbox("standard");
    let root = env.locate().unwrap().unwrap();
    fs::write(root.join("settings.json"), settings).unwrap();
    fs::write(root.join("usage.jsonl"), CALLS).unwrap();
    standard(&Control::default(), &env)
        .import_legacy(false)
        .unwrap();
    let gateway = json(root.join("v2/gateway.json"));
    assert_eq!(
        gateway["settings"]["preferences"]["usageAliases"],
        json!({"alpha":"beta","beta":"merged"})
    );
    // After migration the legacy file must not be consulted for aliases.
    fs::write(
        root.join("settings.json"),
        r#"{"usageAliases":{"alpha":"stale"}}"#,
    )
    .unwrap();
    let out = migrated_usage(&root);
    assert!(out.starts_with("28 tokens all time · 2 calls"), "{out}");
    assert!(
        out.lines()
            .any(|line| line.contains("east/merged") && line.contains("2 calls")),
        "{out}"
    );
}

#[test]
fn empty_and_null_usage_aliases_keep_the_original_models() {
    for settings in [r#"{"usageAliases":{}}"#, r#"{"usageAliases":null}"#] {
        let (_tmp, env) = sandbox("standard");
        let root = env.locate().unwrap().unwrap();
        fs::write(root.join("settings.json"), settings).unwrap();
        fs::write(
            root.join("settings.json.bak"),
            r#"{"usageAliases":{"alpha":"beta"}}"#,
        )
        .unwrap();
        fs::write(root.join("usage.jsonl"), CALLS).unwrap();
        let report = standard(&Control::default(), &env)
            .import_legacy(false)
            .unwrap();
        assert!(!report.contains("Using settings.json.bak"), "{report}");
        let gateway = json(root.join("v2/gateway.json"));
        assert_eq!(
            gateway["settings"]["preferences"]["usageAliases"],
            json!({}),
            "{settings}"
        );
        let out = migrated_usage(&root);
        assert!(
            out.contains("east/alpha") && out.contains("east/beta"),
            "{settings}: {out}"
        );
    }
}

#[test]
fn backup_supplies_both_usage_aliases_and_clear_marks() {
    let (_tmp, env) = sandbox("standard");
    let root = env.locate().unwrap().unwrap();
    // Valid JSON with an incompatible gateway field must invalidate the entire generation.
    fs::write(
        root.join("settings.json"),
        r#"{"allowIPs":42,"usageAliases":{"beta":"hidden"},
        "usageCleared":[{"provider":"east","model":"beta","at":1767312000000}]}"#,
    )
    .unwrap();
    fs::write(
        root.join("settings.json.bak"),
        r#"{"port":5301,"usageAliases":{"alpha":"hidden","beta":"kept"},
        "usageCleared":[{"provider":"east","model":"hidden","at":1767312000000}]}"#,
    )
    .unwrap();
    fs::write(root.join("usage.jsonl"), CALLS).unwrap();
    let report = standard(&Control::default(), &env)
        .import_legacy(false)
        .unwrap();
    assert_eq!(
        report.matches("Using settings.json.bak").count(),
        1,
        "{report}"
    );
    let gateway = json(root.join("v2/gateway.json"));
    assert_eq!(gateway["settings"]["port"], 5301);
    assert_eq!(
        gateway["settings"]["preferences"]["usageAliases"],
        json!({"alpha":"hidden","beta":"kept"})
    );
    let out = migrated_usage(&root);
    assert!(out.starts_with("17 tokens all time · 1 call ·"), "{out}");
    assert!(
        out.contains("east/kept") && !out.contains("east/hidden"),
        "{out}"
    );
}

#[test]
fn settings_and_groups_open_in_runtime() {
    let (_tmp, env) = sandbox("standard");
    let root = env.locate().unwrap().unwrap();
    sample(&root);
    let c = Control::default();
    let job = standard(&c, &env);
    let before = image(&root);
    let preview = job.import_legacy(true).unwrap();
    assert_eq!(image(&root), before);
    assert!(c.events.borrow().is_empty());
    let report = job.import_legacy(false).unwrap();
    for text in [
        report,
        preview,
        fs::read_to_string(root.join("v2/migration.txt")).unwrap(),
    ] {
        assert_eq!(
            text.matches("inactive or missing provider").count(),
            2,
            "{text}"
        );
        for needle in [
            "Group #0 member #1 retained",
            "Group #0 member #2 retained",
            "group #2 disabled",
            "group #4 disabled",
            "group #5 disabled",
            "group #6 disabled",
            "caller #3 disabled",
            "Privacy",
        ] {
            assert!(text.contains(needle), "{needle}: {text}");
        }
        assert!(!text.contains("synthetic"));
    }
    assert_eq!(
        fs::read_to_string(root.join("settings.json")).unwrap(),
        SETTINGS
    );
    let runtime = Runtime::open(&root, Arc::new(Fixed)).unwrap();
    #[cfg(unix)]
    for path in [
        "gateway-keys.json",
        "gateway.json",
        "groups.json",
        "oidc-rules.json",
        "disabled/caller-3.json",
    ] {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(root.join("v2").join(path))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o077, 0, "{path}");
    }
    let frame = runtime.pin();
    let s = &frame.generation.settings;
    assert!(s.lan && s.group_sink && s.no_loop_guard && s.member_model);
    assert_eq!(s.port, 5200);
    assert_eq!(s.proxy, "direct");
    assert_eq!(s.cors_origins, ["https://example.invalid"]);
    assert_eq!(s.allow_ips, ["192.0.2.0/24"]);
    assert_eq!((s.retry_after_cap, s.refusal_retries), (Some(0), Some(2)));
    assert_eq!(
        (
            s.classify_timeout,
            s.group_first_token,
            s.group_patience,
            s.busy_load
        ),
        (21, 13, 6, 95)
    );
    assert_eq!(s.fallback, ["group/main"]);
    assert_eq!(s.preferences.model_ids["east/a"], "aa");
    assert_eq!(s.preferences.hidden_models["east"], ["hidden"]);
    assert!(s.preferences.model_prices.contains_key("east/a"));
    let g = frame.generation.groups.config();
    assert!(g.no_auto_groups);
    assert_eq!(g.auto_group_skip, ["auto-b"]);
    assert_eq!(g.group_order, ["sub", "main"]);
    assert_eq!(g.groups[0].members, ["group/sub", "west/m", "missing/m"]);
    assert_eq!(g.groups[0].weights["group/sub"], 3);
    assert_eq!(g.groups[0].patience, 9);
    assert!(g.groups[1].rules[0].images);
    assert_eq!(g.groups[1].rules[0].target, "east/a");
    assert_eq!(g.groups.len(), 6);
    assert_eq!(g.groups[3].id, "other");
    assert_eq!(g.groups[3].members, ["east/a"]);
    assert!(!g.groups[3].disabled);
    assert!(g.groups[2].disabled && g.groups[4..].iter().all(|g| g.disabled));
    assert_eq!(
        fs::read_to_string(root.join("v2/disabled/group-2.json")).unwrap(),
        r#"{"id":"cycle","members":["group/cycle"]}"#
    );
    assert!(
        !fs::read_to_string(root.join("v2/gateway.json"))
            .unwrap()
            .contains("do-not-open")
    );
}
#[test]
fn scope_limits_usage_and_custom_refusal() {
    let (_tmp, env) = sandbox("portable");
    let root = env.locate().unwrap().unwrap();
    sample(&root);
    standard(&Control::default(), &env)
        .import_legacy(false)
        .unwrap();
    let keys = keyring(&root);
    let now = Fixed.now();
    let owner = keys.check("synthetic-owner", now).unwrap();
    assert_eq!(owner.key_name, "One");
    assert!(owner.issues && owner.quotas);
    let child = keys.check("synthetic-child", now).unwrap();
    assert_eq!(child.key_id, "child");
    assert_eq!(child.models, ["east/b"]);
    assert!(child.browser && !child.issues && !child.quotas);
    let id = json(root.join("v2/key-ids.json"))["east"]["f554c0039f"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(child.allows_account("east", &id));
    assert!(!child.allows_account("east", "f554c0039f"));
    assert!(!child.allows_account("east", "other"));
    let parent = child.issuer.unwrap();
    assert_eq!(parent.key_id, "owner");
    assert_eq!(parent.limits.as_slice()[0].cost, 0.75);
    assert!(parent.limits.as_slice()[0].cache_reads);
    let caps = child.limits.as_slice();
    assert_eq!(caps[0].tokens, 25);
    assert_eq!((caps[1].hours, caps[1].tokens), (3, 20));
    assert_eq!(caps[1].since.unwrap().to_string(), "2026-01-01T00:00:00Z");
    for key in ["synthetic-expired", "synthetic-custom"] {
        assert!(matches!(
            keys.check_request(&[key.into()], now, false).0,
            Err(Denied::Refused(_))
        ))
    }
    let db = SqliteLedger::open(&root.join("v2")).unwrap();
    use moepie_core::budget::{Account, Scope};
    for (id, limits) in [
        (&child.key_id, &child.limits),
        (&parent.key_id, &parent.limits),
    ] {
        let status = db
            .budget_status(
                Account {
                    scope: Scope::Key,
                    id,
                    limits,
                },
                "2026-01-01T23:15:00Z".parse().unwrap(),
                &jiff::tz::TimeZone::UTC,
            )
            .unwrap();
        assert_eq!(status[0].tokens, 17, "{id}");
        assert_eq!(status[0].calls, 1);
    }
    let totals = db
        .totals(&Filter {
            caller_key_id: Some(child.key_id),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(totals.input, 17);
    db.close().unwrap();
}
#[test]
fn bad_scopes_never_become_unrestricted() {
    let (_tmp, env) = sandbox("portable");
    let root = env.locate().unwrap().unwrap();
    let mut docs = vec![
        json!({"accounts":["bad"]}),
        json!({"models":[""]}),
        json!({"unknown":true}),
        json!({"expires":"not a date"}),
        json!({"issuer":"missing"}),
        json!({"limit":{"cost":0.00001}}),
        json!({"limit":{"period":"new"}}),
        json!({"limit":{"tokens":-1}}),
        json!({"moreLimits":[{"hours":0,"period":"hours","tokens":1}]}),
        json!({"off":true}),
        json!({"lan":true}),
        json!({"lan":true}),
    ];
    for (i, d) in docs.iter_mut().enumerate() {
        d["id"] = json!(format!("k{i}"));
        d["secret"] = json!(format!("synthetic-{i}"));
    }
    docs.extend([
        json!({"id":"a","secret":"synthetic-12"}),
        json!({"id":"a","secret":"synthetic-13"}),
        json!({"id":"b","secret":"synthetic-14"}),
        json!({"id":"c","secret":"synthetic-14"}),
    ]);
    fs::write(root.join("caller-keys.json"), json!(docs).to_string()).unwrap();
    let report = standard(&Control::default(), &env)
        .import_legacy(false)
        .unwrap();
    assert!(!report.contains("synthetic"));
    for i in 0..15 {
        assert!(
            matches!(
                keyring(&root)
                    .check_request(&[format!("synthetic-{i}")], Fixed.now(), false)
                    .0,
                Err(Denied::Refused(_))
            ),
            "{i}"
        );
    }
}
#[test]
fn defaults_and_deleted_keys() {
    let (_tmp, env) = sandbox("standard");
    let root = env.locate().unwrap().unwrap();
    let c = Control::default();
    let job = standard(&c, &env);
    job.import_legacy(false).unwrap();
    let runtime = Runtime::open(&root, Arc::new(Fixed)).unwrap();
    assert!(!runtime.pin().generation.settings.lan);
    assert!(runtime.pin().generation.groups.config().groups.is_empty());
    assert!(keyring(&root).list().unwrap().keys.is_empty());
    assert_eq!(
        json(root.join("v2/migration.json"))["policy"]
            .as_object()
            .unwrap()
            .len(),
        4
    );
    fs::remove_file(root.join("v2/gateway-keys.json")).unwrap();
    assert_eq!(
        standard_steps()[0].verify(&root.join("v2")),
        Err(Error::Verify)
    );
    assert!(job.import_legacy(false).unwrap().contains("Already"));
    assert!(!root.join("v2/gateway-keys.json").exists());
}
#[test]
fn unique_sharing_marker_and_ambiguous_records() {
    for (id, doc) in [
        ("main", json!({"id":"main","secret":"synthetic-active"})),
        (
            "",
            json!({"id":"main","secret":"synthetic-active","lan":true}),
        ),
    ] {
        let (_tmp, env) = sandbox("portable");
        let root = env.locate().unwrap().unwrap();
        fs::write(
            root.join("settings.json"),
            json!({"lan":true,"lanKey":"synthetic-old-lan","lanKeyId":id}).to_string(),
        )
        .unwrap();
        fs::write(root.join("caller-keys.json"),json!([
            doc,{"id":"disabled-2","secret":"synthetic-existing","expires":"0001-01-01T00:00:00Z"},
            {"id":"bad","Secret":"synthetic-custom","models":["invalid"]},
            {"id":"disabled-2-","secret":"synthetic-occupied"}
        ]).to_string()).unwrap();
        let report = standard(&Control::default(), &env)
            .import_legacy(false)
            .unwrap();
        assert!(report.contains("caller #2 disabled"));
        let keys = keyring(&root);
        assert!(keys.check("synthetic-active", Fixed.now()).unwrap().default);
        assert!(keys.check("synthetic-old-lan", Fixed.now()).is_err());
        assert!(
            keys.check_request(&["synthetic-custom".into()], Fixed.now(), false)
                .0
                .is_err()
        );
        assert_eq!(
            keys.check("synthetic-existing", Fixed.now())
                .unwrap()
                .key_id,
            "disabled-2"
        );
    }
}

#[test]
fn read_only_survives_import_rotation_and_inheritance() {
    use moepie_core::access::{Edit, oidc};
    let (_tmp, env) = sandbox("portable");
    let root = env.locate().unwrap().unwrap();
    fs::write(
        root.join("settings.json"),
        r#"{"lan":true,"lanKey":"synthetic-reader","lanKeyId":"owner"}"#,
    )
    .unwrap();
    fs::write(root.join("caller-keys.json"),json!([
        {"id":"owner","secret":"synthetic-reader","readOnly":true,"lan":true,"issues":true,"models":["east/*"],"accounts":["east/id"]},
        {"id":"child","secret":"synthetic-child","issuer":"owner","expires":"2030-01-01T00:00:00Z"},
        {"id":"old","secret":"synthetic-old"}
    ]).to_string()).unwrap();
    standard(&Control::default(), &env)
        .import_legacy(false)
        .unwrap();
    let keys = keyring(&root);
    let now = Fixed.now();
    let parent = keys.check("synthetic-reader", now).unwrap();
    assert!(parent.read_only && !parent.issues && !parent.default);
    assert!(keys.sharing(true, now).unwrap().is_none());
    assert!(keys.issued_by(Some(&parent), now).is_err());
    assert!(
        keys.edit(
            "owner",
            &keys.list().unwrap().revision,
            Edit::Issues(true),
            now
        )
        .is_err()
    );
    assert!(matches!(
        oidc::add(
            &root,
            oidc::Rule {
                issuer: "https://build.invalid".into(),
                key: "owner".into(),
                claims: [("sub".into(), "project".into())].into(),
                ..Default::default()
            }
        ),
        Err(oidc::Error::Parent)
    ));
    let child = keys.check("synthetic-child", now).unwrap();
    assert!(child.read_only && child.restricted() && !child.quotas);
    let new = keys
        .rotate("owner", &keys.list().unwrap().revision)
        .unwrap();
    assert!(keys.check(new.secret(), now).unwrap().read_only);
    assert!(keys.refresh(&child, now).unwrap().read_only);
    assert!(!keys.check("synthetic-old", now).unwrap().read_only);
    let bytes = fs::read_to_string(root.join("v2/gateway-keys.json")).unwrap();
    assert_eq!(bytes.matches("readOnly").count(), 1);
}

#[test]
fn legacy_mirror_cannot_replace_a_named_key() {
    for (id, secret) in [
        ("lan-b22b0884a1614afec821f59c", "synthetic-other"),
        ("named", "synthetic-old-lan"),
    ] {
        let (_tmp, env) = sandbox("standard");
        let root = env.locate().unwrap().unwrap();
        fs::write(
            root.join("settings.json"),
            r#"{"lan":true,"lanKey":"synthetic-old-lan"}"#,
        )
        .unwrap();
        fs::write(
            root.join("caller-keys.json"),
            json!([{"id":id,"secret":secret,"off":true}]).to_string(),
        )
        .unwrap();
        standard(&Control::default(), &env)
            .import_legacy(false)
            .unwrap();
        let keys = keyring(&root);
        assert_eq!(keys.list().unwrap().keys.len(), 1);
        assert!(keys.check("synthetic-old-lan", Fixed.now()).is_err());
    }
}

#[test]
fn settings_only_sharing_and_revocation() {
    for (enabled, id, secret, want) in [
        (true, "", "synthetic-old-lan", true),
        (false, "", "synthetic-old-lan", false),
        (true, "gone", "synthetic-old-lan", false),
        (true, "", "sk-magpie-revoked-test", false),
    ] {
        let (_tmp, env) = sandbox("old-name");
        let root = env.locate().unwrap().unwrap();
        fs::write(
            root.join("settings.json"),
            json!({"lan":enabled,"lanKeyId":id,"lanKey":secret,"allowIPs":null}).to_string(),
        )
        .unwrap();
        let report = standard(&Control::default(), &env)
            .import_legacy(false)
            .unwrap();
        assert!(!report.contains(secret));
        assert_eq!(
            json(root.join("v2/gateway.json"))["settings"]["allowIPs"],
            json!([])
        );
        let who = keyring(&root).check(secret, Fixed.now());
        assert_eq!(who.is_ok(), want);
        if want {
            let who = who.unwrap();
            assert!(who.default);
            assert_eq!(who.key_id, "lan-b22b0884a1614afec821f59c");
        }
    }
}
#[test]
fn invalid_guards_are_isolated_without_dropping_known_credentials() {
    let (_tmp, env) = sandbox("standard");
    let root = env.locate().unwrap().unwrap();
    fs::write(
        root.join("settings.json"),
        r#"{"lan":true,"lanKey":"synthetic-old-lan","redact":false,"proxy":null,"visible":null}"#,
    )
    .unwrap();
    fs::write(
        root.join("caller-keys.json"),
        r#"[
        {"id":"alias","Secret":"synthetic-alias","LAN":true,"extra":true},
        {"ID":"same","secret":"synthetic-disabled","off":true},
        {"id":"same","secret":"synthetic-repeated"},
        {"id":"a","secret":"synthetic-managed","Secret":"synthetic-other"},
        {"id":"shadow","secret":"synthetic-shadow","secret":null,"off":true},
        {"id":"huge","secret":"synthetic-huge","limit":{"cost":1e999}},
        {"id":"healthy","name":"Kept","secret":"synthetic-healthy","accounts":["sign-in/user-id"]}
    ]"#,
    )
    .unwrap();
    let report = standard(&Control::default(), &env)
        .import_legacy(false)
        .unwrap();
    assert!(!report.contains("Privacy") && !report.contains("synthetic"));
    let keys = keyring(&root);
    for suffix in [
        "alias", "disabled", "repeated", "managed", "other", "shadow", "huge",
    ] {
        assert!(
            matches!(
                keys.check_request(&[format!("synthetic-{suffix}")], Fixed.now(), false)
                    .0,
                Err(Denied::Refused(_))
            ),
            "{suffix}"
        );
    }
    assert!(keys.check("synthetic-old-lan", Fixed.now()).is_err());
    let k = keys.check("synthetic-healthy", Fixed.now()).unwrap();
    assert_eq!(k.key_name, "Kept");
    assert!(k.allows_account("sign-in", "user-id"));
    assert!(!k.allows_account("sign-in", "other"));
}

#[test]
fn unknown_rules_and_empty_groups_do_not_affect_valid_siblings() {
    let (_tmp, env) = sandbox("standard");
    let root = env.locate().unwrap().unwrap();
    fs::write(root.join("providers.json"),r#"{"groups":[
        {"id":"healthy","members":["east/m"]},
        {"id":"","name":"bad","members":["east/m"]},
        {"id":"auto","auto":true,"members":["east/m"]},
        {"id":"w","members":["east/m"],"rules":[{"use":"east/m","extra":true,"images":true}]},
        {"id":"t","members":["east/m"],"rules":[{"use":"east/m","time":{"from":"10:00","to":"16:00","bad":1}}]},
        {"id":"empty"},
        {"id":"broken","match":["["]}
    ]}"#).unwrap();
    let report = standard(&Control::default(), &env)
        .import_legacy(false)
        .unwrap();
    for i in 1..=6 {
        assert!(report.contains(&format!("group #{i} disabled")), "{report}");
    }
    let config = moepie_core::routes::groups::GroupFile::open(&root.join("v2/groups.json"))
        .unwrap()
        .snapshot();
    assert_eq!(config.groups[0].name, "healthy");
    assert_eq!(config.groups.iter().filter(|g| !g.disabled).count(), 1);
}

#[test]
fn fallback_and_rollback_keep_original_bytes() {
    let (_tmp, env) = sandbox("damaged");
    let root = env.locate().unwrap().unwrap();
    sample(&root);
    for name in ["settings.json", "providers.json", "caller-keys.json"] {
        fs::rename(root.join(name), root.join(format!("{name}.bak"))).unwrap();
        fs::write(root.join(name), "broken").unwrap();
    }
    let before = image(&root);
    let c = Control::default();
    let job = standard(&c, &env);
    let report = job.import_legacy(false).unwrap();
    assert_eq!(report.matches("Using settings.json.bak").count(), 1);
    assert_eq!(report.matches("Using caller-keys.json.bak").count(), 1);
    assert!(keyring(&root).check("synthetic-owner", Fixed.now()).is_ok());
    let names = [
        "v2/groups.json",
        "v2/gateway.json",
        "v2/gateway-keys.json",
        "settings.json",
    ];
    for name in names {
        fs::write(root.join(name), "synthetic-after").unwrap();
    }
    let report = job.rollback().unwrap();
    assert!(report.contains("keys revoked only in 0.2 may work again"));
    assert!(!report.contains("synthetic"));
    let moved = sibling(&root, "moepie-0.2.x-");
    for name in names {
        assert!(report.contains(name));
        assert_eq!(
            fs::read_to_string(moved.join(name)).unwrap(),
            "synthetic-after"
        );
    }
    assert_eq!(after_recovery(&root, &before), before);
    fs::write(root.join("caller-keys.json.bak"), "broken").unwrap();
    assert_eq!(
        job.import_legacy(true),
        Err(Error::Config("caller-keys.json"))
    );
}
