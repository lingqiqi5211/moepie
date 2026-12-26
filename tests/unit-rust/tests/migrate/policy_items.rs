use super::*;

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
