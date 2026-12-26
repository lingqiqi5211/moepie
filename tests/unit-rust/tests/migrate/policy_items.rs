use super::*;
use moepie_core::{
    catalog::FetchError,
    gateway_settings::{Error as SettingsError, GatewayFile},
};

fn with_backup(name: &str, value: serde_json::Value, check: impl FnOnce(&Path, &str)) {
    let (_tmp, env) = sandbox("standard");
    let root = env.locate().unwrap().unwrap();
    fs::write(root.join(name), value.to_string()).unwrap();
    fs::write(
        root.join("settings.json.bak"),
        r#"{"port":6100,"proxy":"direct","usageCleared":[{"at":1767312000000}]}"#,
    )
    .unwrap();
    fs::write(root.join("providers.json.bak"), r#"{"groups":[]}"#).unwrap();
    let before = image(&root);
    let c = Control::default();
    let job = standard(&c, &env);
    let preview = job.import_legacy(true).unwrap();
    assert_eq!(image(&root), before);
    let report = job.import_legacy(false).unwrap();
    for text in [
        &preview,
        &report,
        &fs::read_to_string(root.join("v2/migration.txt")).unwrap(),
    ] {
        assert!(
            !text.contains(".bak") && !text.contains("synthetic") && !text.contains("bad host")
        );
    }
    assert_eq!(
        fs::read_to_string(root.join(name)).unwrap(),
        value.to_string()
    );
    check(&root, &report);
}

#[test]
fn names_are_not_routing_ids() {
    for second in ["Code", "code", "Other"] {
        let groups = json!([
            {"id":"fast-code","name":"Code","members":["east/a"]},
            {"id":"deep-code","name":second,"members":["east/b"],"weights":{"east/b":7},"routing":"weight","rules":[{"use":"east/b","images":true}]},
            {"id":"fast-code","name":"Duplicate","members":["east/c"]}
        ]);
        with_backup(
            "providers.json",
            json!({"groups":groups}),
            |root, report| {
                let runtime = Runtime::open(root, Arc::new(Fixed)).unwrap();
                let frame = runtime.pin();
                let view = &frame.generation.groups;
                assert_eq!(view.config().groups.len(), 2);
                assert_eq!(view.find("group/fast-code").unwrap().0.members, ["east/a"]);
                let group = view.find("group/deep-code").unwrap().0;
                assert_eq!(group.name, second);
                assert_eq!(group.members, ["east/b"]);
                assert_eq!(group.weight("east/b"), 7);
                assert_eq!(group.routing, "weight");
                assert!(group.rules[0].images);
                assert_eq!(
                    view.group_for("Code").as_deref(),
                    (second == "Other").then_some("group/fast-code")
                );
                assert!(!report.contains("group #1 disabled"));
                assert!(report.contains("group #2 disabled (duplicate id)"));
                assert_eq!(json(root.join("v2/disabled/group-2.json")), groups[2]);
            },
        );
    }
}

#[test]
fn invalid_proxy_preserves_primary_and_blocks_outbound() {
    for raw in [
        "ftp://user:synthetic@bad.invalid",
        "http://bad host",
        "http://bad\thost",
    ] {
        with_backup(
            "settings.json",
            json!({"port":6200,"proxy":raw,"allowIPs":["192.0.2.1"]}),
            |root, report| {
                assert!(report.contains("Invalid global proxy"));
                let runtime = Runtime::open(root, Arc::new(Fixed)).unwrap();
                let frame = runtime.pin();
                let s = &frame.generation.settings;
                assert_eq!(s.port, 6200);
                assert_eq!(s.allow_ips, ["192.0.2.1"]);
                assert_eq!(s.proxy, raw);
                let url = "https://192.0.2.1/".parse().unwrap();
                let pool = &frame.connections.clients;
                assert_eq!(pool.proxy(&url, None, &[]), Err(FetchError::Invalid));
                assert_eq!(pool.proxy(&url, Some("direct"), &[]), Ok(None));
                let local = "http://192.168.1.2/".parse().unwrap();
                // Go returns a parse error before the LAN exemption. An
                // unsupported but parseable scheme can still bypass for LAN.
                if raw.starts_with("ftp:") {
                    assert_eq!(pool.proxy(&local, None, &[]), Ok(None));
                } else {
                    assert_eq!(pool.proxy(&local, None, &[]), Err(FetchError::Invalid));
                }
                assert_eq!(
                    pool.proxy(&local, Some("proxy.invalid:8888"), &[])
                        .unwrap()
                        .unwrap()
                        .port(),
                    Some(8888)
                );
                assert_eq!(
                    pool.proxy(&"http://127.0.0.1/".parse().unwrap(), None, &[]),
                    Ok(None)
                );
                let store = GatewayFile::open(root).unwrap();
                let original = fs::read(GatewayFile::path(root)).unwrap();
                let mut changed = json(GatewayFile::path(root));
                changed["settings"]["proxy"] = json!("http://another bad host");
                fs::write(GatewayFile::path(root), changed.to_string()).unwrap();
                assert!(matches!(store.reload(), Err(SettingsError::Invalid)));
                fs::write(GatewayFile::path(root), original).unwrap();
                let mut edited = store.snapshot().settings.clone();
                edited.port = 6300;
                let saved = store
                    .replace(&store.snapshot().revision(), edited.clone())
                    .unwrap();
                edited.proxy = "ftp://another.invalid".into();
                assert!(matches!(
                    store.replace(&saved.revision(), edited.clone()),
                    Err(SettingsError::Invalid)
                ));
                edited.proxy = "direct".into();
                store.replace(&saved.revision(), edited).unwrap();
                assert_eq!(store.reload().unwrap().settings.proxy, "direct");
                let mut doc = json(GatewayFile::path(root));
                doc["settings"]["proxy"] = json!(raw);
                fs::write(GatewayFile::path(root), doc.to_string()).unwrap();
                assert!(matches!(store.reload(), Err(SettingsError::Invalid)));
            },
        );
    }
}
#[test]
fn valid_global_proxy_stays_active() {
    with_backup(
        "settings.json",
        json!({"port":6200,"proxy":"proxy.invalid:8888"}),
        |root, report| {
            assert!(!report.contains("Invalid global proxy"));
            let runtime = Runtime::open(root, Arc::new(Fixed)).unwrap();
            let ip = "https://192.0.2.1/".parse().unwrap();
            let proxy = runtime
                .pin()
                .connections
                .clients
                .proxy(&ip, None, &[])
                .unwrap()
                .unwrap();
            assert_eq!(proxy.as_str(), "http://proxy.invalid:8888/");
            let blank = moepie_server::outbound::Clients::with_proxies(
                "",
                moepie_server::outbound::Proxies {
                    http: "http://bad host".into(),
                    https: "proxy.invalid:8888".into(),
                    ..Default::default()
                },
            );
            let private = "https://192.168.1.2/".parse().unwrap();
            assert_eq!(blank.proxy(&private, None, &[]), Ok(None));
            assert_eq!(blank.proxy(&ip, None, &[]).unwrap(), Some(proxy));
            // A LAN request never needs the environment proxy, even when
            // that proxy is malformed. Only an explicit global is parsed first.
            let local = "http://192.168.1.2/".parse().unwrap();
            assert_eq!(blank.proxy(&local, None, &[]), Ok(None));
            let public = "http://192.0.2.1/".parse().unwrap();
            assert_eq!(blank.proxy(&public, None, &[]), Err(FetchError::Invalid));
        },
    );
}

pub(super) fn usage_rows(root: &Path) {
    fs::write(
        root.join("usage.jsonl"),
        ["a", "b", "c"]
            .map(|model| {
                json!({"t":"2026-01-01T00:00:00Z","provider":"east","model":model,"in":1})
                    .to_string()
            })
            .join("\n"),
    )
    .unwrap();
}

#[test]
fn invalid_clears_leave_other_models_and_settings_alone() {
    for bad in [
        json!({"provider":"east","model":" ","at":1767312000000_i64}),
        json!({"at":i64::MAX}),
        json!({"at":0}),
        json!({"at":-1}),
        json!({"at":"synthetic"}),
        json!({"at":1767312000000_i64,"provider":false}),
        json!({"at":1767312000000_i64,"provider":"east","model":false}),
        json!(null),
        json!(23),
    ] {
        let (_tmp, env) = sandbox("standard");
        let root = env.locate().unwrap().unwrap();
        let marks = json!([{"provider":" east ","model":" a ","at":1767312000000_i64},bad,{"provider":"east","model":"b","at":1767312000000_i64}]);
        fs::write(
            root.join("settings.json"),
            json!({"port":6200,"usageCleared":marks}).to_string(),
        )
        .unwrap();
        fs::write(
            root.join("settings.json.bak"),
            r#"{"port":6100,"usageCleared":[{"at":1767312000000}]}"#,
        )
        .unwrap();
        usage_rows(&root);
        let c = Control::default();
        let job = standard(&c, &env);
        for text in [
            job.import_legacy(true).unwrap(),
            job.import_legacy(false).unwrap(),
        ] {
            assert_eq!(text.matches("usageCleared #1 skipped").count(), 1);
            assert_eq!(text.matches("usageCleared").count(), 1);
            assert!(!text.contains(".bak") && !text.contains("synthetic"));
        }
        assert_eq!(
            GatewayFile::open(&root).unwrap().snapshot().settings.port,
            6200
        );
        let db = SqliteLedger::open(&root.join("v2")).unwrap();
        assert_eq!(db.totals(&Filter::default()).unwrap().requests, 1);
        assert_eq!(
            db.totals(&Filter {
                model: Some("c".into()),
                ..Default::default()
            })
            .unwrap()
            .requests,
            1
        );
        db.close().unwrap();
    }
}
