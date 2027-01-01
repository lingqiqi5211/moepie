mod groups;
use groups::*;
use moepie_core::{catalog::Preferences, routes::groups::*};
use serde_json::{json, value::to_raw_value};
fn decision_inputs() -> Inputs {
    let mut dedicated = provider("judge", &["manual"]);
    dedicated.decide = Some("http://127.0.0.1:12345/decide".into());
    dedicated.endpoints = Default::default();
    let mut disabled = dedicated.clone();
    disabled.id = "off".into();
    disabled.enabled = false;
    // Snapshot construction never sends requests. Loopback is ready without a key.
    let mut local = dedicated.clone();
    local.id = "local".into();
    local.keys.clear();
    let mut idle = local.clone();
    idle.id = "idle".into();
    idle.decide = Some("https://idle.example.invalid/decide".into());
    let mut chat = provider("chat", &["ordinary"]);
    chat.endpoints.chat = Some("http://127.0.0.1:12345/chat".into());
    chat.decide = dedicated.decide.clone();
    inputs(
        vec![dedicated, disabled, idle, local, chat],
        Preferences::default(),
    )
}

#[test]
fn unlisted_decision_members_cannot_mix_with_chat_even_when_off_or_idle() {
    let inputs = decision_inputs();
    let listed = inputs.catalog.listing("off").unwrap().decisions[0]
        .id
        .clone();
    let s = Snapshot::build(inputs, Config::default());
    let kept = ["off/unlisted".to_owned(), "idle/unlisted".to_owned()];
    for id in &kept {
        assert_eq!(s.member_id(id, &kept), Ok(id.clone()));
    }
    let local = "local/unlisted";
    assert_eq!(s.member_id(local, &[]), Ok(local.to_owned()));
    let refused = [
        "off/unlisted",
        "idle/unlisted",
        listed.as_str(),
        "chat/unlisted",
        "judge/ ",
        "missing/unlisted",
    ];
    assert_eq!(
        refused.map(|id| (id, s.member_id(id, &[]))),
        refused.map(|id| (id, Err(Error::Invalid("unknown model"))))
    );
    for member in [
        "judge/unlisted",
        "judge/manual",
        "off/unlisted",
        "idle/unlisted",
    ] {
        let mixed = group(json!({"id":"mixed","members":[member,"chat/ordinary"]}));
        assert_eq!(
            s.save(mixed),
            Err(Error::Invalid(
                "decision group cannot mix conversation settings"
            )),
            "{member}"
        );
    }
}

#[test]
fn decision_group_accepts_qualified_names_outside_the_picks_but_is_not_chat() {
    let s = Snapshot::build(decision_inputs(), Config::default());
    let member = "judge/unlisted";
    assert_eq!(s.member_id(member, &[]), Ok(member.to_owned()));
    assert_eq!(s.route(member), Some(("judge".into(), "unlisted".into())));
    assert_eq!(s.route("chat/unlisted"), None);
    let config = s
        .save(group(
            json!({"id":"judges","members":[member,"judge/manual"]}),
        ))
        .unwrap();
    let saved = Snapshot::build(decision_inputs(), config);
    let (_, members) = saved.find("group/judges").unwrap();
    assert_eq!(paths(members), ["judge/unlisted", "judge/manual"]);
    assert!(saved.entries().iter().all(|entry| entry.group != "judges"));
    let nested = group(json!({"id":"parent","members":["group/judges"]}));
    assert_eq!(
        saved.save(nested).unwrap_err(),
        Error::Invalid("nested decision group")
    );
}

#[test]
fn auto_identity() {
    let mut prefs = Preferences::default();
    prefs.model_same_as.insert("b/alias".into(), "m-1.2".into());
    let s = Snapshot::build(
        inputs(
            vec![
                provider("a", &["m-1.2", "m-1-2"]),
                provider("b", &["alias"]),
            ],
            prefs,
        ),
        Config::default(),
    );
    assert_eq!(s.groups().len(), 1);
    let (g, ms) = s.find("auto/m-1.2[1m]").unwrap();
    assert_eq!(g.id, "auto-m-1-2");
    assert!(g.auto && s.config().groups.is_empty());
    assert_eq!(paths(ms), ["a/m-1.2", "b/alias"]);
    assert_eq!(s.group_for("m-1.2[1m]").unwrap(), "group/auto-m-1-2");
    assert_eq!(
        s.canonical_ref("auto/m-1.2:High[1m]"),
        "group/auto-m-1-2:high[1m]"
    );
    assert_eq!(
        s.public_ref("group/auto-m-1-2:high[1m]"),
        "auto/m-1.2:high[1m]"
    );
    // Excluding the first provider also removes its influence on discovery order.
    let mut cfg = Config::default();
    cfg.set_skip(&["a".into()]);
    let s = Snapshot::build(
        inputs(
            vec![
                provider("a", &["x", "y"]),
                provider("b", &["y", "x"]),
                provider("c", &["x", "y"]),
            ],
            Preferences::default(),
        ),
        cfg,
    );
    assert_eq!(
        s.groups().iter().map(|g| g.id.as_str()).collect::<Vec<_>>(),
        ["auto-y", "auto-x"]
    );
    assert_eq!(s.find("auto/x").unwrap().0.members, ["b/x", "c/x"]);
}
#[test]
fn auto_ref_prefers_catalog_spelling() {
    let mut i = inputs(
        vec![provider("a", &["m-1-2"]), provider("b", &["m-1-2"])],
        Preferences::default(),
    );
    i.metadata =
        moepie_core::catalog::Metadata::parse(br#"{"vendor":{"models":{"m-1.2":{}}}}"#, None)
            .unwrap()
            .into();
    let s = Snapshot::build(i, Config::default());
    assert_eq!(s.public_ref("group/auto-m-1-2"), "auto/m-1.2");
}

#[test]
fn auto_names() {
    let mut prefs = Preferences::default();
    prefs
        .model_names
        .insert("a/x".into(), "Private nickname".into());
    let mut i = inputs(vec![provider("a", &["x"]), provider("b", &["x"])], prefs);
    let e = i.catalog.lookup("a/x").unwrap();
    assert_eq!(e.model.name, "Private nickname");
    let s = Snapshot::build(i.clone(), Config::default());
    assert_eq!(s.groups()[0].name, "x");
    assert!(s.group_for("Private nickname").is_none());
    let live = serde_json::from_value(
        json!({"a":{"models":[{"id":"x","name":"Vendor label","plain":"Short"}]}}),
    )
    .unwrap();
    i.catalog = moepie_core::catalog::Snapshot::build(
        &i.providers,
        &i.preferences,
        Default::default(),
        &live,
        i.now,
    )
    .unwrap()
    .into();
    let s = Snapshot::build(i, Config::default());
    assert_eq!(s.groups()[0].name, "Vendor label");
    assert_eq!(s.group_for("Vendor label").as_deref(), Some("group/auto-x"));
}
#[test]
fn auto_availability() {
    let mut a = provider("a", &["x"]);
    a.enabled = false;
    let mut b = provider("b", &["x"]);
    for enabled in [false, true] {
        b.enabled = enabled;
        let s = Snapshot::build(
            inputs(vec![a.clone(), b.clone()], Preferences::default()),
            Config::default(),
        );
        let (g, ms) = s.find("auto/x").unwrap();
        assert_eq!(g.members, ["a/x", "b/x"]);
        assert_eq!(ms.len(), usize::from(enabled));
    }
    let s = snap(
        json!({"groups":[{"id":"auto-x","members":["a/x","gone/m","gone/kept"],"rules":[{"use":"gone/kept","images":true}],"weights":{"gone/m":4},"off":["gone/m"]}]}),
    );
    let (g, _) = s.find("auto/x").unwrap();
    assert_eq!(g.members, ["a/x", "gone/kept"]);
    assert!(g.off.is_empty() && g.weights.is_empty());
    assert_eq!(s.config().groups[0].members.len(), 3);
}
#[test]
fn snapshot_reuse() {
    let s = snap(json!({"groups":[{"id":"new","members":["a/y","b/x"],"former":["old"]}]}));
    let (g, a) = s.find("group/new").unwrap();
    let (old, b) = s.find("group/old[1m]").unwrap();
    assert!(std::ptr::eq(g, old) && std::ptr::eq(a, b));
    let mut draft = g.clone();
    draft.members.clear();
    assert!(s.members_of(&draft).is_empty());
    assert_eq!(paths(a), ["a/y", "b/x"]);
}
#[test]
fn nested_paths() {
    let s = snap(
        json!({"groups":[{"id":"left","routing":"rotate","members":["group/right","a/x","b/x"]},{"id":"right","members":["group/left","b/x"],"weights":{"b/x":7}}]}),
    );
    let (_, ms) = s.find("group/left").unwrap();
    assert_eq!(paths(ms), ["b/x", "a/x"]);
    let m = &ms[0];
    assert_eq!(m.via[0].routing, "rotate");
    assert_eq!((m.at, m.weight, m.also[0].at), (0, 7, 2));
    assert_eq!(m.path, ["group/right", "b/x"]);
    assert_eq!(m.below(1).unwrap().id, "b/x");
    assert_eq!(m.member_in("b/x").unwrap().at, 2);
    assert_eq!(m.homed(&["group/right".into()]).unwrap().id, "group/right");
}
#[test]
fn provider_fallbacks() {
    let mut p = provider("p", &["a", "b"]);
    p.routing.insert(
        "fallback".into(),
        to_raw_value(&["p/b[1m]", "group/fail"]).unwrap(),
    );
    let mut i = inputs(vec![p, provider("q", &["z"])], Preferences::default());
    i.defaults.fallback = vec!["group/fail".into(), "p/missing".into(), "q/z".into()];
    let s = Snapshot::build(
        i,
        Config {
            groups: vec![group(json!({"id":"fail","members":["p/b","p/a"]}))],
            ..Default::default()
        },
    );
    assert_eq!(paths(&s.fallbacks("p")), ["p/b", "p/a", "q/z"]);
    assert_eq!(s.groups_after("p/b"), ["group/fail"]);
}
#[test]
fn unlisted_members() {
    let s = snap(
        json!({"groups":[{"id":"quiet","name":"Quiet","members":["a/x:high","b/x"],"unlists":true,"off":["b/x"]}]}),
    );
    assert_eq!(s.unlisted("a/x"), ["Quiet"]);
    assert_eq!(s.unlisted("b/x"), ["Quiet"]);
    assert_eq!(s.route("b/x").unwrap().0, "b");
    assert!(s.unlisted("a/y").is_empty());
    let mut kept = provider("kept", &["x", "y"]);
    kept.discovery
        .insert("unlisted".into(), to_raw_value(&true).unwrap());
    kept.discovery.insert(
        "contexts".into(),
        to_raw_value(&json!({"x":128000})).unwrap(),
    );
    let i = inputs(
        vec![kept, provider("shown", &["x"])],
        Preferences::default(),
    );
    assert!(i.catalog.lookup("kept/x").is_none());
    let s = Snapshot::build(
        i,
        serde_json::from_value(json!({"groups":[
            {"id":"inner","match":["kept/*"],"unlists":true},
            {"id":"outer","members":["group/inner","shown/x"],"unlists":true},
            {"id":"idle","members":["kept/x:high"],"disabled":true,"unlists":true}
        ]}))
        .unwrap(),
    );
    assert_eq!(
        paths(s.find("group/inner").unwrap().1),
        ["kept/x", "kept/y"]
    );
    assert_eq!(paths(s.find("auto/x").unwrap().1), ["kept/x", "shown/x"]);
    assert_eq!(s.entries()[0].entry.model.context, 128000);
    assert_eq!(s.unlisted("kept/x"), ["inner"]);
    assert_eq!(
        s.member_groups("kept/x"),
        ["group/inner", "group/idle", "group/auto-x"]
    );
    assert_eq!(s.groups_after("kept/x"), ["group/inner"]);
    assert_eq!(s.route("x").unwrap().0, "kept");
}
#[test]
fn effort_suffix() {
    let s = snap(
        json!({"groups":[{"id":"g","members":["a/tag:low","a/x:HIGH+low+high","a/x:medium","a/x:none"]}]}),
    );
    let (_, ms) = s.find("group/g").unwrap();
    assert_eq!(
        paths(ms),
        ["a/tag:low", "a/x:low+high", "a/x:medium", "a/x:none"]
    );
    assert_eq!(ms[0].model, "tag:low");
    assert_eq!(ms[1].levels, ["low", "high"]);
    assert_eq!(ms[2].effort, "medium");
    assert_eq!(s.member_effort("model:free").0, "model:free");
    assert_eq!(s.member_effort("a/x:turbo"), ("a/x:turbo", String::new()));
    assert_eq!(s.member_effort("a/x:low+low"), ("a/x", "low".into()));
    let t = Snapshot::build(
        inputs(vec![provider("a", &["odd:high"])], Default::default()),
        Config::default(),
    );
    assert_eq!(
        t.member_effort("a/odd:high:low"),
        ("a/odd:high", "low".into())
    );
    assert_eq!(t.member_effort("a/odd:high"), ("a/odd:high", String::new()));
}
