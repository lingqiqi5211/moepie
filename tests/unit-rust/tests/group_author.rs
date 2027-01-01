pub mod groups;
use groups::*;
use moepie_core::routes::groups::*;
use serde_json::json;
#[test]
fn draft_validation() {
    let s = snap(json!({"groups":[{"id":"daily","name":"Daily","members":["old/gone"]}]}));
    let offered = ["a/x".into(), "b/z".into()];
    let text = r#"<think>{no}</think> ```json {"name":"Daily","id":"Daily","members":["magpie/a/x:high","b/z","b/z"],"weights":{"magpie/b/z":5},"rules":[{"use":"magpie/b/z","time":{"from":"13:00","to":"14:00"}}],"roles":{"b/z":" spare ","a/x:high":" ","missing":"no"},"routing":"smart","summary":" OK ","unmet":null} ```"#;
    let d = s.draft(text, &offered, "Asia/Shanghai", None).unwrap();
    assert_eq!(d.group.id, "daily-2");
    assert_eq!(d.group.name, "Daily 2");
    assert_eq!(d.group.members, ["a/x:high", "b/z"]);
    assert_eq!(d.group.weight("b/z"), 5);
    assert_eq!(
        d.group.rules[0].time.as_ref().unwrap().zone,
        "Asia/Shanghai"
    );
    assert_eq!(d.roles.len(), 1);
    assert_eq!(d.roles["b/z"], "spare");
    assert_eq!(d.summary, "OK");
    let custom = s
        .draft(
            r#"{"members":["a/x"],"routing":"addon/choose"}"#,
            &offered,
            "",
            None,
        )
        .unwrap();
    assert_eq!(custom.group.routing, "addon/choose");
    assert!(d.group.routing.is_empty());
    for bad in [
        "no JSON",
        r#"{"members":["a/x"],"routing":"bad"}"#,
        r#"{"members":["a/y"]}"#,
        r#"{"members":["a/x"],"rules":[{"use":"b/z","images":true}]}"#,
        r#"{"members":["a/x"],"classifier":"b/x"}"#,
    ] {
        assert!(s.draft(bad, &offered, "", None).is_err(), "{bad}")
    }
    let d = s
        .draft(
            r#"{"name":"Change","members":["old/gone"]}"#,
            &offered,
            "",
            Some(&s.config().groups[0]),
        )
        .unwrap();
    assert_eq!(d.group.id, "daily");
    assert_eq!(s.config().groups[0].name, "Daily");
    assert_eq!(s.config().groups.len(), 1);
    let d = s
        .draft(
            r#"{"members":["group/daily"],"unmet":["no spare","no images"]}"#,
            &offered,
            "",
            None,
        )
        .unwrap();
    assert_eq!(d.unmet, ["no spare", "no images"]);
    assert_eq!(d.group.members, ["group/daily"]);
    assert!(
        s.draft(
            r#"{"members":["group/daily"]}"#,
            &offered,
            "",
            Some(&s.config().groups[0])
        )
        .is_err()
    );
}
#[test]
fn draft_distinguishes_empty_answers_from_invalid_json() {
    let s = snap(json!({}));
    let fail = |text: &str| s.draft(text, &["a/x".into()], "", None).unwrap_err();
    for text in ["no", "{bad JSON}", "<think>private reasoning</think>no"] {
        assert_eq!(fail(text), Error::Invalid("draft JSON"));
    }
    for text in ["", " \n", "<think>private reasoning</think>\n"] {
        let error = fail(text);
        assert_eq!(error.to_string(), "the model answered with nothing");
        assert!(!format!("{error:?}").contains("private reasoning"));
    }
}

#[test]
fn draft_errors() {
    let s = snap(json!({}));
    let fail = |v: serde_json::Value| {
        s.draft(&v.to_string(), &["a/x".into()], "", None)
            .unwrap_err()
    };
    assert_eq!(
        fail(
            json!({"members":["a/y","a/y","a/x"],"rules":[{"use":"a/y","more":["b/z:low"]}],"classifier":"gone/judge"})
        ),
        Error::DraftMembers("a/y, b/z:low, gone/judge".into())
    );
    assert_eq!(
        fail(json!({"members":["a/x"],"routing":"missing"})),
        Error::DraftRouting("missing".into())
    );
    let e = fail(json!({"members":["example","x/sk-dummy","a".repeat(1000)]}));
    assert!(!format!("{e:?}").contains("example") && !e.to_string().contains("dummy"));
    assert!(e.to_string().ends_with('…') && e.to_string().len() < 160);
    let many: Vec<_> = (0..15).map(|i| format!("missing/{i}")).collect();
    let e = fail(json!({"members":many})).to_string();
    assert!(e.contains("missing/7") && !e.contains("missing/8"));
}
#[test]
fn incomplete_prices_use_model_size() {
    let s = Snapshot::build(
        inputs(
            vec![provider("p", &["pro", "other", "mini"])],
            Default::default(),
        ),
        Config::default(),
    );
    for (strong, cheap) in [(40., 0.), (0., 4.)] {
        let prices = [
            ("p/pro".into(), (strong, true)),
            ("p/mini".into(), (cheap, false)),
        ]
        .into_iter()
        .collect();
        let t = s.templates(&prices, &[]);
        assert_eq!(t[0].group.members, ["p/pro", "p/mini"]);
        assert_eq!(t[1].group.members, ["p/mini", "p/pro"]);
    }
}

#[test]
fn template_choices() {
    let i = inputs(
        vec![
            provider("a", &["gemini-pro", "m-8b", "m-70b", "too-dear", "image"]),
            provider("b", &["m-flash", "other"]),
        ],
        Default::default(),
    );
    let s = Snapshot::build(
        i,
        serde_json::from_value(
            json!({"groups":[{"id":"smart-split","name":"Daily","members":["b/other"]}]}),
        )
        .unwrap(),
    );
    let prices = [
        ("a/gemini-pro", 50.),
        ("a/m-8b", 6.),
        ("a/m-70b", 5.),
        ("a/too-dear", 120.),
        ("b/m-flash", 3.),
        ("b/other", 40.),
        ("a/image", 90.),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), (v, true)))
    .collect();
    let mut t = s.templates(&prices, &["judge/jev".into()]);
    assert_eq!(t[0].group.members, ["a/gemini-pro", "a/m-70b"]);
    assert_eq!(t[0].group.classifier, "judge/jev");
    assert!(t[0].group.rules[0].compact);
    assert!(
        t[0].group
            .rules
            .last()
            .unwrap()
            .intent
            .starts_with("an easy")
    );
    assert_eq!(t[1].group.members, ["a/m-70b", "b/m-flash", "a/gemini-pro"]);
    assert_eq!(t[2].group.members, ["a/gemini-pro", "b/other"]);
    t = s.templates(&prices, &[]);
    let c = s.add_template(t.remove(0), "Daily").unwrap();
    assert_eq!(c.groups[1].id, "smart-split-2");
    assert_eq!(c.groups[1].name, "Daily 2");
    assert_eq!(c.groups[0].members, ["b/other"]);
    let empty = Snapshot::build(inputs(vec![], Default::default()), Config::default());
    assert_eq!(
        empty.templates(&Default::default(), &[])[0].need,
        "provider"
    );
    let one = Snapshot::build(
        inputs(vec![provider("p", &["gemini-pro"])], Default::default()),
        Config::default(),
    );
    let t = one.templates(&Default::default(), &[]);
    assert_eq!(t[0].need, "cheap");
    assert_eq!(t[2].need, "providers");
}
