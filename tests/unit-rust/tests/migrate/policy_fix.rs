use super::*;
use moepie_core::routes::groups::Group;
use serde_json::Value;

#[test]
fn read_only_review_lan_marker_cannot_displace_a_real_sharing_key() {
    for (id, lan, owner) in [("", true, true), ("reader", false, true), ("", true, false)] {
        let (_tmp, env) = sandbox("portable");
        let root = env.locate().unwrap().unwrap();
        fs::write(
            root.join("settings.json"),
            json!({"lan":true,"lanKeyId":id,"lanKey":"synthetic-mirror"}).to_string(),
        )
        .unwrap();
        fs::write(root.join("caller-keys.json"), json!([
            {"id":"reader","secret":"synthetic-reader","readOnly":true,"browser":true,"lan":lan},
            {"id":"owner","secret":"synthetic-owner","lan":owner}
        ]).to_string()).unwrap();
        standard(&Control::default(), &env)
            .import_legacy(false)
            .unwrap();
        let keys = keyring(&root);
        let reader = keys.check("synthetic-reader", Fixed.now()).unwrap();
        assert!(reader.read_only && reader.browser && !reader.default);
        assert_eq!(
            keys.check("synthetic-owner", Fixed.now()).unwrap().default,
            owner
        );
        assert!(keys.check("synthetic-mirror", Fixed.now()).is_err());
    }
}

fn offline(mut group: Value) {
    let (_tmp, env) = sandbox("standard");
    let root = env.locate().unwrap().unwrap();
    group["id"] = json!("pool");
    group["name"] = json!("Pool");
    group["routing"] = json!("weight");
    group["patience"] = json!(17);
    let target = group["rules"][0]["use"].as_str().unwrap().to_owned();
    group["weights"] = json!({(target):7});
    let mut file: Value = serde_json::from_str(GROUPS).unwrap();
    file["providers"][0]["preset"] = json!("remote-magpie");
    file["groups"] = json!([group]);
    fs::write(root.join("providers.json"), file.to_string()).unwrap();
    let report = standard(&Control::default(), &env)
        .import_legacy(false)
        .unwrap();
    let runtime = Runtime::open(&root, Arc::new(Fixed)).unwrap();
    let frame = runtime.pin();
    let groups = &frame.generation.groups;
    let expected: Group = serde_json::from_value(group).unwrap();
    assert_eq!(
        groups.config().groups.as_slice(),
        std::slice::from_ref(&expected),
        "{report}"
    );
    assert!(groups.find("group/pool").is_some());
    assert!(
        groups.check(expected).is_err(),
        "editor must still validate live references"
    );
    assert!(
        report.contains("Group #0") && report.contains("catalog"),
        "{report}"
    );
    assert!(!root.join("v2/disabled/group-0.json").exists());
}
#[test]
fn offline_classifier() {
    for classifier in ["codex/gpt-5-mini", "group/absent", "west/m", "bare"] {
        offline(
            json!({"members":["east/a"],"classifier":classifier,"effort":"auto","rules":[{"use":"east/a","intent":"code"}]}),
        );
    }
}
#[test]
fn offline_nested_auto() {
    offline(
        json!({"members":["group/auto-claude-opus-4-6","east/a"],"rules":[{"use":"east/a","images":true}]}),
    );
}
#[test]
fn offline_pattern() {
    offline(
        json!({"members":[],"match":["openrouter/*:free"],"rules":[{"use":"openrouter/m1:free","images":true}]}),
    );
}
#[test]
fn offline_fast() {
    offline(
        json!({"members":["east/a"],"fast":["east/a"],"rules":[{"use":"east/a","images":true}]}),
    );
}
#[test]
fn offline_still_rejects_structural_errors() {
    let (_tmp, env) = sandbox("standard");
    let root = env.locate().unwrap().unwrap();
    let groups = json!([
        {"id":"a","members":["group/missing","group/b"]},
        {"id":"b","members":["group/a"]},
        {"id":"c","match":["east/*"],"rules":[{"use":"east/a","tokens":-1,"images":true}]},
        {"id":"d","members":["group/missing"],"levels":["nope"]},
        {"id":"e","members":["group/missing"],"weights":{"future/x":1001}},
        {"id":"f","members":["group/missing"],"rules":[{"use":"east/a","images":true}]},
        {"id":"g","match":["east/*"],"rules":[{"images":true}]},
        {"id":"h","members":["group/i:fast"]},
        {"id":"i","members":["group/h:fast"]}
    ]);
    fs::write(
        root.join("providers.json"),
        json!({"groups":groups}).to_string(),
    )
    .unwrap();
    standard(&Control::default(), &env)
        .import_legacy(false)
        .unwrap();
    let runtime = Runtime::open(&root, Arc::new(Fixed)).unwrap();
    let frame = runtime.pin();
    let groups = &frame.generation.groups.config().groups;
    assert_eq!(groups.len(), 9);
    assert!(groups.iter().all(|g| g.disabled));
}

fn run_file(name: &str, text: &str, check: impl FnOnce(&Path, &str)) {
    let (_tmp, env) = sandbox("standard");
    let root = env.locate().unwrap().unwrap();
    fs::write(root.join(name), text).unwrap();
    let report = standard(&Control::default(), &env)
        .import_legacy(false)
        .unwrap();
    check(&root, &report);
}
#[test]
fn broken_children_keep_their_ids() {
    run_file(
        "providers.json",
        r#"{"groups":[{"id":"parent","members":["group/child","east/a"]},{"id":"child","members":42},{"id":"auto-gpt-5","unknown":true},{"name":"no-id"}]}"#,
        |root, report| {
            let runtime = Runtime::open(root, Arc::new(Fixed)).unwrap();
            let frame = runtime.pin();
            let view = &frame.generation.groups;
            assert_eq!(view.config().groups.len(), 3, "{report}");
            assert_eq!(
                view.find("group/parent").unwrap().0.members,
                ["group/child", "east/a"]
            );
            for name in ["group/child", "group/auto-gpt-5"] {
                assert!(view.disabled(name).is_some());
            }
            for n in 1..4 {
                assert!(root.join(format!("v2/disabled/group-{n}.json")).exists())
            }
        },
    );
}
#[test]
fn broken_keys_prevent_sharing_fallback() {
    for (body, want) in [
        ("[123]", false),
        (
            r#"[{"id":"a","secret":"synthetic-key","lan":"yes"}]"#,
            false,
        ),
        ("[null]", true),
        ("[]", true),
    ] {
        let (_tmp, env) = sandbox("standard");
        let root = env.locate().unwrap().unwrap();
        fs::write(
            root.join("settings.json"),
            r#"{"lan":true,"lanKey":"synthetic-mirror"}"#,
        )
        .unwrap();
        fs::write(root.join("caller-keys.json"), body).unwrap();
        let report = standard(&Control::default(), &env)
            .import_legacy(false)
            .unwrap();
        assert_eq!(
            keyring(&root)
                .check("synthetic-mirror", Fixed.now())
                .is_ok(),
            want,
            "{body}"
        );
        assert!(!report.contains("synthetic"));
    }
}
#[test]
fn damaged_gateway_settings_use_backup() {
    for bad in [
        r#"{"allowIPs":42,"allowIPs":[]}"#,
        r#"{"lan":true,"LAN":null}"#,
        r#"{"port":5200,"Port":5201}"#,
        r#"{"proxy":"direct","proxy":null}"#,
        r#"{"Port":"bad"}"#,
        r#"{"allowIPs":42}"#,
        r#"{"lan":"yes"}"#,
        r#"{"lanKeyId":false}"#,
        r#"{"lanKey":42}"#,
        r#"{"modelIDs":true}"#,
        r#"{"theme":1,"theme":2}"#,
    ] {
        let (_tmp, env) = sandbox("standard");
        let root = env.locate().unwrap().unwrap();
        fs::write(root.join("settings.json"), bad).unwrap();
        let c = Control::default();
        let job = standard(&c, &env);
        assert_eq!(
            job.import_legacy(true),
            Err(Error::Config("settings.json")),
            "{bad}"
        );
        fs::write(
            root.join("settings.json.bak"),
            r#"{"Port":5301,"allowIPs":["192.0.2.1"]}"#,
        )
        .unwrap();
        let report = job.import_legacy(false).unwrap();
        assert_eq!(report.matches("Using settings.json.bak").count(), 1);
        let s = json(root.join("v2/gateway.json"));
        assert_eq!(s["settings"]["port"], 5301);
        assert_eq!(s["settings"]["allowIPs"], json!(["192.0.2.1"]));
        assert_eq!(fs::read_to_string(root.join("settings.json")).unwrap(), bad);
    }
}
#[test]
fn legacy_settings_case_null_and_unrelated_values() {
    run_file(
        "settings.json",
        r#"{"Port":5201,"allowIPs":null,"theme":123,"lang":123}"#,
        |root, _| {
            let s = json(root.join("v2/gateway.json"));
            assert_eq!(s["settings"]["port"], 5201);
            assert_eq!(s["settings"]["allowIPs"], json!([]));
        },
    );
}
#[test]
fn disabled_parent_rule_is_dormant() {
    use moepie_core::access::{Edit, oidc};
    let (_tmp, env) = sandbox("standard");
    let root = env.locate().unwrap().unwrap();
    fs::write(root.join("caller-keys.json"),r#"[{"id":"owner","secret":"synthetic-owner","issues":true,"off":true},{"id":"cannot","secret":"synthetic-cannot","off":true}]"#).unwrap();
    let rules:Vec<_>=["owner","missing","cannot"].map(|id|json!({"id":id,"key":id,"issuer":"https://issuer.invalid","audience":"ci","claims":{"repository":"org/app"},"ttl":600})).into();
    fs::write(root.join("oidc-rules.json"), json!(rules).to_string()).unwrap();
    standard(&Control::default(), &env)
        .import_legacy(false)
        .unwrap();
    assert_eq!(json(oidc::path(&root)), json!([rules[0]]));
    assert!(oidc::rules(&root).unwrap().is_empty());
    let keys = keyring(&root);
    keys.edit(
        "owner",
        &keys.list().unwrap().revision,
        Edit::Enabled(true),
        Fixed.now(),
    )
    .unwrap();
    assert_eq!(oidc::rules(&root).unwrap()[0].parent, "owner");
}
#[test]
fn receipt_requires_policy() {
    let (_tmp, env) = sandbox("standard");
    let root = env.locate().unwrap().unwrap();
    let c = Control::default();
    let job = standard(&c, &env);
    job.import_legacy(false).unwrap();
    let path = root.join("v2/migration.json");
    let mut receipt = json(path.clone());
    receipt.as_object_mut().unwrap().remove("policy");
    fs::write(&path, receipt.to_string()).unwrap();
    let before = image(&root);
    assert_eq!(job.import_legacy(false), Err(Error::Recovery));
    assert_eq!(before, image(&root));
}
#[test]
fn normalized_members_keep_off_pause_and_overrides() {
    let mut file: Value = serde_json::from_str(GROUPS).unwrap();
    file["groups"] = json!([{"id":"pool","members":[" east/a:fast "," east/b "],"off":[" east/a "],"weights":{" east/a:fast ":8," gone/c ":5},"placed":[" east/a:fast "," gone/c "],"rules":[{"use":" east/b:fast ","pause":true,"agents":["codex"]}]}]);
    run_file("providers.json", &file.to_string(), |root, _| {
        let runtime = Runtime::open(root, Arc::new(Fixed)).unwrap();
        let frame = runtime.pin();
        let groups = &frame.generation.groups;
        let (g, ms) = groups.find("group/pool").unwrap();
        assert_eq!(g.members, ["east/a", "east/b"]);
        assert_eq!(g.off, ["east/a"]);
        assert_eq!(g.fast, ["east/a"]);
        assert_eq!(g.weight("east/a"), 8);
        assert_eq!(g.weight("gone/c"), 5);
        assert_eq!(g.placed, ["east/a", "gone/c"]);
        assert_eq!(g.rules[0].target, "east/b");
        assert_eq!(ms.len(), 1);
        assert_eq!(ms[0].model, "b");
        let q = moepie_core::routes::groups::RuleRequest {
            agent: "codex".into(),
            ..Default::default()
        };
        assert!(g.paused_out(ms, &q).0.is_empty());
    });
}
#[test]
fn group_envelope_case_and_duplicates() {
    let (_tmp, env) = sandbox("standard");
    let root = env.locate().unwrap().unwrap();
    let c = Control::default();
    let job = standard(&c, &env);
    fs::write(root.join("providers.json"), r#"{"groups":[],"GROUPS":[]}"#).unwrap();
    assert_eq!(
        job.import_legacy(true),
        Err(Error::Config("providers.json"))
    );
    fs::write(root.join("providers.json.bak"),r#"{"Groups":[{"id":"mine","members":["east/a"]}],"GroupOrder":["mine"],"NoAutoGroups":true,"AutoGroupSkip":["west"]}"#).unwrap();
    let report = job.import_legacy(false).unwrap();
    assert_eq!(report.matches("Using providers.json.bak").count(), 1);
    let runtime = Runtime::open(&root, Arc::new(Fixed)).unwrap();
    let frame = runtime.pin();
    let cfg = frame.generation.groups.config();
    assert_eq!(cfg.groups.len(), 1);
    assert_eq!(cfg.group_order, ["mine"]);
    assert!(cfg.no_auto_groups);
    assert_eq!(cfg.auto_group_skip, ["west"]);
}
#[test]
fn privacy_warning_for_partial_configuration() {
    for raw in [
        r#"{"redact":true}"#,
        r#"{"redactPersonal":true}"#,
        r#"{"redactWords":["synthetic-private"]}"#,
        r#"{"redactWords":[],"redactPersonal":false}"#,
    ] {
        run_file("settings.json", raw, |_, report| {
            assert_eq!(
                report.contains("no redaction engine"),
                !raw.contains("false")
            );
            assert!(!report.contains("synthetic-private"));
        });
    }
}
#[test]
fn unrepresentable_secret_reported_privately() {
    run_file(
        "caller-keys.json",
        r#"[{"id":"bad","secret":"synthetic space"},{"id":"x"},{"id":"y","secret":"synthetic-z","extra":1},{"id":"y","secret":"synthetic-z"}]"#,
        |root, report| {
            assert!(
                report.contains("caller #0: cannot store disabled key (empty secret")
                    && report.contains("caller #1: cannot store disabled key (missing")
                    && report.matches("cannot store disabled key").count() == 2,
                "{report}"
            );
            assert!(!report.contains("synthetic"));
            let stored = keyring(root).list().unwrap().keys;
            assert_eq!(stored.len(), 1);
            assert!(stored[0].off);
        },
    );
}
#[test]
fn damaged_file_error_names_only_the_input() {
    for name in [
        "providers.json",
        "settings.json",
        "caller-keys.json",
        "oidc-rules.json",
    ] {
        let (_tmp, env) = sandbox("standard");
        let root = env.locate().unwrap().unwrap();
        fs::write(root.join(name), "synthetic-broken").unwrap();
        let err = standard(&Control::default(), &env)
            .import_legacy(true)
            .unwrap_err()
            .to_string();
        assert!(err.contains(name) && !err.contains("synthetic"), "{err}");
    }
}
#[test]
fn custom_wins_over_hidden() {
    let mut groups = [
        json!({"id":"auto-m","hidden":true}),
        json!({"id":"auto-m","members":["east/m"]}),
    ];
    for _ in 0..2 {
        run_file(
            "providers.json",
            &json!({"groups":groups}).to_string(),
            |root, report| {
                let runtime = Runtime::open(root, Arc::new(Fixed)).unwrap();
                let frame = runtime.pin();
                let view = &frame.generation.groups;
                assert_eq!(view.config().groups.len(), 1);
                assert_eq!(view.find("group/auto-m").unwrap().0.members, ["east/m"]);
                assert!(!report.contains("duplicate id"));
            },
        );
        groups.reverse();
    }
}
