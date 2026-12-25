mod groups;
use groups::*;
use moepie_core::{catalog::Preferences, routes::groups::*};
use serde_json::json;
fn empty() -> Snapshot {
    snap(json!({}))
}
fn build(c: Config) -> Snapshot {
    Snapshot::build(sample(), c)
}
#[test]
fn auto_switch() {
    let s = empty();
    let mut c = s.set_auto(false).unwrap();
    assert_eq!(build(c.clone()).stand_in("auto/x"), Some("a/x"));
    assert!(s.stand_in("auto/x").is_none());
    c.no_auto_groups = false;
    c.set_skip(&[" A ".into(), "a".into()]);
    assert_eq!(c.auto_group_skip, ["a"]);
    let t = build(c.clone());
    assert_eq!(t.stand_in("auto/x"), Some("b/x"));
    assert!(t.stand_in("auto/y").is_none());
    c.rename_provider("a", "bee");
    assert_eq!(c.auto_group_skip, ["bee"]);
    let t = build(
        s.save(group(json!({"id":"outer","members":["auto/x"]})))
            .unwrap(),
    );
    assert_eq!(t.set_auto(false), Err(Error::InUse));
    let c = t.save(t.find("auto/x").unwrap().0.clone()).unwrap();
    let u = build(c);
    assert!(build(u.set_auto(false).unwrap()).find("auto/x").is_some());
}
#[test]
fn pattern_members() {
    let s = empty();
    let g = group(
        json!({"name":"Pool","members":["a/x:high","*/X","re:B/(x|z)"],"off":["b/x"],"rules":[{"use":"b/z","tokens":1}]}),
    );
    let t = build(s.save(g).unwrap());
    let (g, ms) = t.find("group/pool").unwrap();
    assert_eq!(g.matched, ["b/x", "b/z"]);
    assert_eq!(paths(ms), ["a/x:high", "b/z"]);
    assert_eq!(t.pattern_hits(g), [2, 2]);
    assert_eq!(t.save(g.clone()).unwrap().groups[0].members, ["a/x:high"]);
    assert_eq!(
        t.rename("pool", "renamed").unwrap().groups[0].members,
        ["a/x:high"]
    );
    for bad in ["literal", "re:", "re:(([", "re:*x"] {
        assert!(
            s.check(group(json!({"id":"a","match":[bad]}))).is_err(),
            "{bad}"
        );
    }
    let t = build(
        s.save(group(json!({"name":"none","match":["zzz/*"]})))
            .unwrap(),
    );
    assert!(t.find("group/none").unwrap().1.is_empty());
}
#[test]
fn unsupported_patterns() {
    let patterns = [r"re:a/\p{Han}+", r"re:\Qa/x\E", "missing/*", "a/y*"];
    let s = snap(json!({"groups":[{"id":"old","match":patterns}]}));
    let (g, ms) = s.find("group/old").unwrap();
    assert_eq!(paths(ms), ["a/y"]);
    assert_eq!(s.config().groups[0].patterns, patterns);
    let report = s.pattern_report(g);
    assert_eq!(report.iter().map(|r| r.0).collect::<Vec<_>>(), patterns);
    assert!(report[0].1.is_err() && report[1].1.is_err());
    assert_eq!(report[2].1, Ok(0));
    assert_eq!(report[3].1, Ok(1));
    assert!(s.check(g.clone()).is_err());
    let cfg = s.rename("old", "renamed").unwrap();
    assert_eq!(cfg.groups[0].patterns, patterns);
}
#[test]
fn pattern_placement() {
    let s = empty();
    let g = group(json!({"id":"g","members":["b/z"],"match":["a/*"],"placed":["a/y","b/z","a/x"]}));
    let t = build(s.save(g).unwrap());
    let (g, _) = t.find("group/g").unwrap();
    assert_eq!(&g.members[..3], ["a/y", "b/z", "a/x"]);
    let mut new = t.config().groups[0].clone();
    new.placed.clear();
    new.members.push("b/x".into());
    let mut c = t.save(new).unwrap();
    c.rename_provider("a", "x");
    assert_eq!(&c.groups[0].placed[..4], ["x/y", "b/z", "b/x", "x/x"]);
}
#[test]
fn manual_and_off() {
    let s = empty();
    let mut g = group(
        json!({"id":"pick","members":["a/x","b/z"],"off":["a/x","b/z","ghost"],"rules":[{"use":"a/x","tokens":3}]}),
    );
    assert!(s.save(g.clone()).is_err());
    g.routing = "manual".into();
    let mut c = s.save(g).unwrap();
    assert_eq!(c.groups[0].pick, "a/x");
    assert!(c.pick("pick", "bad").is_err());
    c.pick("pick", "b/z").unwrap();
    let t = build(c);
    let (g, ms) = t.find("group/pick").unwrap();
    assert!(g.live().is_empty() && !g.rules.is_empty());
    assert_eq!(paths(ms), ["b/z"]);
}
#[test]
fn member_weights() {
    let s = empty();
    let mut g = group(
        json!({"id":"w","members":["a/x:high","b/z"],"weights":{"a/x:HIGH":4,"b/z":1,"ghost":7}}),
    );
    let mut clean = s.check(g.clone()).unwrap();
    assert_eq!(clean.weights.len(), 1);
    assert_eq!(clean.weight("a/x:high"), 4);
    clean.rename_member("a/x:high", "a/x");
    assert_eq!(clean.weight("a/x"), 4);
    for bad in [-1, 1001] {
        g.weights.insert("b/z".into(), bad);
        assert!(s.check(g.clone()).is_err())
    }
    g.set_weight("b/z", 1000);
    assert_eq!(s.check(g).unwrap().weight("b/z"), 1000);
}
#[test]
fn fast_members() {
    let s = empty();
    let g = group(json!({"id":"g","members":["a/gpt-demo:high:fast","a/odd:fast"]}));
    let t = build(s.save(g).unwrap());
    let (g, ms) = t.find("group/g").unwrap();
    assert_eq!(g.fast, ["a/gpt-demo:high"]);
    assert!(ms[0].fast && !ms[1].fast);
    let mut edited = g.clone();
    edited.off = edited.fast.clone();
    edited.rename_member("a/gpt-demo:high", "a/gpt-demo:low");
    let edited = t.check(edited).unwrap();
    assert_eq!(edited.fast, ["a/gpt-demo:low"]);
    assert_eq!(edited.off, edited.fast);
    assert_eq!(ms[1].model, "odd:fast");
    for m in ["auto/x:fast", "a/x:fast", "group/auto-x:fast"] {
        assert!(s.check(group(json!({"id":"g","members":[m]}))).is_err())
    }
    let mut p = provider("vendor", &["claude-opus-5"]);
    p.endpoints.anthropic = Some("https://api.anthropic.com".into());
    let u = Snapshot::build(
        inputs(
            vec![p, provider("other", &["claude-opus-5"])],
            Preferences::default(),
        ),
        Config::default(),
    );
    assert!(u.can_fast("vendor", "claude-opus-4-8-20260501"));
    assert!(!u.can_fast("other", "claude-opus-4-8-20260501"));
    assert!(!u.can_fast("vendor", "claude-sonnet-5"));
}
#[test]
fn identity_and_rename() {
    let s = snap(
        json!({"groups":[{"id":"inner","members":["a/x"]},{"id":"outer","members":["group/inner","b/z"],"weights":{"group/inner":7},"rules":[{"use":"b/z","more":["group/inner"],"images":true}]}],"groupOrder":["inner"]}),
    );
    assert_eq!(s.rename("inner", "outer"), Err(Error::Exists));
    let t = build(s.rename("inner", "New.1").unwrap());
    assert_eq!(t.find("group/inner").unwrap().0.id, "new.1");
    let outer = t.find("group/outer").unwrap().0;
    assert_eq!(outer.weight("group/new.1"), 7);
    assert_eq!(outer.rules[0].more, ["group/new.1"]);
    let again = build(t.rename("new.1", "next").unwrap());
    for id in ["group/inner", "group/new.1", "group/next"] {
        assert_eq!(again.find(id).unwrap().0.id, "next");
    }
    let u = build(
        again
            .save(group(json!({"id":"inner","members":["b/z"]})))
            .unwrap(),
    );
    assert_eq!(paths(u.find("group/inner").unwrap().1), ["b/z"]);
    assert_eq!(u.find("group/new.1").unwrap().0.former, ["new.1"]);
    let v = build(u.delete(&["inner".into()]).unwrap());
    assert!(v.find("group/inner").is_none());
    let v = build(empty().rename("auto-x", "custom").unwrap());
    assert_eq!(v.config().removed().collect::<Vec<_>>(), ["auto-x"]);
    assert_eq!(v.find("auto/x").unwrap().0.id, "custom");
    assert!(!v.find("group/custom").unwrap().0.auto);
    assert_eq!(
        empty()
            .check(group(json!({"name":"Line..v1.2","members":["a/x"]})))
            .unwrap()
            .id,
        "line.v1.2"
    );
}
#[test]
fn rename_model_refs() {
    let mut c: Config=serde_json::from_value(json!({"groups":[
        {"id":"a","members":["p/m","p/m:high","p/mm"],"match":["p/m*"],"placed":["p/mm","p/m"],"fast":["p/m"],"off":["p/m"],"weights":{"p/m":8,"p/n":4},"pick":"p/m","rules":[{"use":"p/m","more":["p/mm"],"images":true}]},
        {"id":"b","classifier":"p/m","rules":[{"use":"x/y","more":["p/m"],"intent":"code"}]}
    ]})).unwrap();
    c.rename_model("p/m", "p/n");
    let g = &c.groups[0];
    assert_eq!(g.members, ["p/n", "p/m:high", "p/mm"]);
    assert_eq!(g.patterns, ["p/m*"]);
    assert_eq!(g.placed, ["p/mm", "p/n"]);
    assert_eq!(g.fast, ["p/n"]);
    assert_eq!(g.off, g.fast);
    assert_eq!(g.pick, "p/n");
    assert_eq!(g.weight("p/n"), 8);
    assert_eq!(g.weight("p/m"), 1);
    assert_eq!(g.rules[0].uses(), ["p/n", "p/mm"]);
    assert_eq!(c.groups[1].rules[0].more, ["p/n"]);
    assert_eq!(c.groups[1].classifier, "p/n");
}
#[test]
fn rename_preferences() {
    let mut p = Preferences::default();
    let ids = vec!["group/old".into(), "a".into(), "group/new".into()];
    p.hidden_models.insert("test".into(), ids.clone());
    p.ordered_models.insert("test".into(), ids.clone());
    p.picked_models.insert("test".into(), ids.clone());
    p.fast_picks.insert("test".into(), ids.clone());
    let mut d = Defaults {
        fallback: ids,
        ..Default::default()
    };
    moepie_core::routes::groups::rename_preferences(&mut p, &mut d, "old", "new");
    assert_eq!(p.hidden_models["test"], ["a", "group/new"]);
    assert_eq!(p.ordered_models["test"], ["group/new", "a"]);
    assert_eq!(d.fallback, p.ordered_models["test"]);
    assert_eq!(p.picked_models["test"], p.hidden_models["test"]);
    assert_eq!(p.fast_picks["test"], p.ordered_models["test"]);
}
#[test]
fn order_and_copy() {
    let s = snap(
        json!({"groups":[{"id":"a","name":"A","members":["a/y"]},{"id":"b","members":["b/z"]}]}),
    );
    assert!(s.set_order(&["b".into(), "b".into()]).is_err());
    assert!(s.set_order(&["unknown".into()]).is_err());
    let t = build(s.set_order(&["b".into()]).unwrap());
    assert_eq!(t.groups()[0].id, "b");
    let renamed = build(t.rename("b", "first").unwrap());
    let copied = build(renamed.copy("first", "Other").unwrap());
    assert!(copied.find("group/other").unwrap().0.former.is_empty());
    let without_original = build(copied.delete(&["first".into()]).unwrap());
    assert!(without_original.find("group/b").is_none());
    let added = build(
        renamed
            .save(group(json!({"id":"last","members":["a/y"]})))
            .unwrap(),
    );
    assert_eq!(
        added
            .groups()
            .iter()
            .map(|g| g.id.as_str())
            .collect::<Vec<_>>(),
        ["first", "a", "auto-x", "last"]
    );
    let mut c = t.copy("a", "A").unwrap();
    assert_eq!(c.group_order, ["b", "a", "a-2", "auto-x"]);
    c.mirror_order(&["a-2".into(), "missing".into()]);
    assert_eq!(c.group_order, ["a-2", "missing", "b", "a", "auto-x"]);
    assert_eq!(c.groups[2].name, "A 2");
}
#[test]
fn group_switch() {
    let mut c = snap(
        json!({"groups":[{"id":"a","members":["a/x"]},{"id":"b","members":["group/a","b/z"]}]}),
    )
    .config()
    .clone();
    assert!(c.switch("auto-x", false).is_err());
    c.switch("a", false).unwrap();
    let s = build(c);
    assert!(s.find("group/a").is_none() && s.disabled("a").is_some());
    assert_eq!(paths(s.find("group/b").unwrap().1), ["b/z"]);
    let mut c = s.save(s.disabled("a").unwrap().clone()).unwrap();
    assert!(c.groups[0].disabled);
    c.switch("a", true).unwrap();
    assert!(build(c).find("group/a").is_some());
}
#[test]
fn bulk_delete() {
    let s = snap(
        json!({"groups":[{"id":"a","members":["group/auto-x"]},{"id":"b","members":["group/a"]}]}),
    );
    assert_eq!(s.delete(&["a".into()]), Err(Error::InUse));
    assert_eq!(
        s.delete(&["b".into(), "missing".into()]),
        Err(Error::Missing)
    );
    assert!(s.find("group/b").is_some());
    let mut c = s
        .delete(&["a".into(), "b".into(), "auto-x".into()])
        .unwrap();
    assert_eq!(c.groups.len(), 1);
    assert_eq!(c.named_count(), 0);
    assert_eq!(c.removed().collect::<Vec<_>>(), ["auto-x"]);
    assert!(c.groups[0].hidden && build(c.clone()).find("auto/x").is_none());
    c.show("auto-x");
    assert!(build(c).find("auto/x").is_some());
}
#[test]
fn parent_edits() {
    let s = snap(
        json!({"groups":[{"id":"parent","members":["group/sub"]},{"id":"sub","members":["group/lost","group/loop","a/x"]},{"id":"loop","members":["group/sub","b/z"]}]}),
    );
    let mut parent = s.find("group/parent").unwrap().0.clone();
    parent.name = "Edited".into();
    let edited = build(s.save(parent.clone()).unwrap());
    assert_eq!(edited.groups()[0].name, "Edited");
    assert_eq!(
        paths(edited.find("group/parent").unwrap().1),
        ["b/z", "a/x"]
    );
    parent.members.push("group/lost".into());
    assert_eq!(
        s.check(parent).unwrap_err(),
        Error::MissingGroup("lost".into())
    );
    assert_eq!(
        s.check(group(json!({"id":"loop","members":["group/parent"]}))),
        Err(Error::Invalid("circular group"))
    );
}
#[test]
fn classifier_validation() {
    let mut deep = empty();
    for i in 0..=9 {
        let m = if i == 0 {
            "a/x".to_string()
        } else {
            format!("group/g{}", i - 1)
        };
        let result = deep.save(group(json!({"id":format!("g{i}"),"members":[m]})));
        if i == 9 {
            assert_eq!(result.unwrap_err(), Error::Invalid("group depth"));
            break;
        }
        deep = build(result.unwrap());
    }
    for bad in [
        json!({"use":"a/x","pause":true,"images":true}),
        json!({"use":"a/x","pause":true,"agents":["cli"],"more":["b/z"]}),
        json!({"use":"a/x","useEffort":"on","images":true}),
        json!({"use":"a/x","time":{"from":"0:00","to":"00:00"}}),
        json!({"use":"a/x","time":{"from":"23:00","to":"06:00","zone":"bad/zone"}}),
        json!({"use":"a/x","time":{"from":"24:00","to":"8"}}),
        json!({"use":"a/x","intent":"界".repeat(201)}),
        json!({"use":"a/x","tokens":-1}),
    ] {
        assert!(matches!(
            deep.check(group(
                json!({"id":"test","members":["a/x","b/z"],"rules":[bad]})
            )),
            Err(Error::Rule(1, _))
        ));
    }
    let s = snap(json!({"groups":[{"id":"a","members":["a/x"]},{"id":"b","members":["group/a"]}]}));
    for id in ["group/a", "group/b", "group/missing", "auto/x:high"] {
        assert!(s.check(group(json!({"id":"a","members":[id]}))).is_err())
    }
    let mut g =
        group(json!({"id":"intent","members":["a/y"],"rules":[{"use":"a/y","intent":"small"}]}));
    assert!(s.check(g.clone()).is_err());
    let levels = s
        .check(group(
            json!({"id":"levels","members":["a/x"],"levels":["XHIGH","low","HIGH","low"]}),
        ))
        .unwrap();
    assert_eq!(levels.levels, ["low", "high", "xhigh"]);
    for bad in ["group/intent", "group/absent", "unknown/model"] {
        g.classifier = bad.into();
        assert!(s.check(g.clone()).is_err(), "{bad}");
    }
    g.classifier = "group/a".into();
    let mut disabled = s.config().clone();
    disabled.switch("a", false).unwrap();
    assert!(build(disabled).check(g.clone()).is_err());
    let mut plain = g.clone();
    plain.rules.clear();
    assert!(s.check(plain).unwrap().classifier.is_empty());
    let mut c = s.save(g).unwrap();
    let renamed = build(c.clone()).rename("a", "changed").unwrap();
    assert_eq!(
        renamed
            .groups
            .iter()
            .find(|g| g.id == "intent")
            .unwrap()
            .classifier,
        "group/changed"
    );
    assert_eq!(c.switch("a", false), Err(Error::InUse));
    assert_eq!(
        build(c).delete(&["a".into(), "b".into()]),
        Err(Error::InUse)
    );
}
