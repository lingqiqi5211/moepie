pub mod groups;
use groups::*;
use moepie_core::routes::groups::*;
use moepie_unit_tests::TestSandbox;
use serde_json::{Value, json};
#[test]
fn share_roundtrip() {
    let s = snap(
        json!({"groups":[{"id":"smart","name":"Smart","disabled":true,"members":["a/x:high","b/x","a/y"],"routing":"order","affinity":"session","patience":90,"off":["b/x"],"classifier":"a/y","levels":["low","high"],"rules":[{"use":"a/y","intent":"hard & <easy>"},{"use":"b/x","time":{"from":"22:00","to":"08:00","days":["fri"]}},{"use":"a/y","folders":["private"]},{"use":"a/y","pause":true,"exceptFolders":["private"]}]},{"id":"pattern","match":["a/*"]}]}),
    );
    let text = s.share("smart").unwrap();
    assert!(text.contains(r#""magpie":"routing-group","version":1"#) && text.contains(r"\u0026"));
    for hidden in ["private", "disabled", "relay.invalid", "example"] {
        assert!(!text.contains(hidden))
    }
    let (c, r) = s.import(&format!("```json\n{text}\n```")).unwrap();
    assert_eq!(
        (r.id.as_str(), r.name.as_str(), r.rules),
        ("smart-2", "Smart 2", 0)
    );
    let g = c.groups.last().unwrap();
    assert_eq!(g.members, c.groups[0].members);
    assert_eq!(g.off, ["b/x"]);
    assert_eq!(g.classifier, "a/y");
    assert_eq!(g.rules.len(), 2);
    assert!(!g.disabled);
    assert_eq!(g.rules[1].time.as_ref().unwrap().days, ["fri"]);
    let pat = s.share("pattern").unwrap();
    assert!(pat.contains("\"members\":null"));
    assert!(!pat.contains("a/x"));
    assert_eq!(
        s.import(&pat).unwrap().0.groups.last().unwrap().patterns,
        ["a/*"]
    );
}
#[test]
fn share_missing() {
    let s = snap(json!({}));
    let text = json!({"magpie":"routing-group","version":1,"group":{"name":"Remote","members":["relay/y:high","gone/n","group/nested","relay/x"],"weights":{"relay/y:high":5},"off":["gone/n"],"fast":["relay/x"],"classifier":"gone/judge","rules":[{"use":"gone/n","more":["relay/y:high","relay/x"],"tokens":5},{"use":"gone/n","images":true},{"use":"relay/x","intent":"hard"},{"use":"relay/x","folders":["private"]}]}});
    let (c, r) = s.import(&text.to_string()).unwrap();
    assert_eq!(r.missing, ["gone/n", "group/nested", "gone/judge"]);
    assert_eq!(r.instead, ["relay/y:high → a/y:high", "relay/x → a/x"]);
    assert_eq!(r.rules, 3);
    let g = &c.groups[0];
    assert_eq!(g.members, ["a/y:high", "a/x"]);
    assert_eq!(g.weight("a/y:high"), 5);
    assert_eq!(g.rules[0].uses(), g.members);
    assert!(g.off.is_empty() && g.classifier.is_empty() && g.fast.is_empty());
}
#[test]
fn share_errors() {
    let s = snap(json!({}));
    for (text, why) in [
        ("xxx", "not_shared"),
        ("{broken}", "not_shared"),
        (r#"{"magpie":"other","version":1}"#, "not_shared"),
        (r#"{"magpie":"routing-group"}"#, "no_format"),
        (
            r#"{"magpie":"routing-group","version":1,"group":{"members":"a/x"}}"#,
            "unreadable",
        ),
    ] {
        assert_eq!(s.import(text).unwrap_err(), Error::Share(why))
    }
    assert_eq!(
        s.import(r#"{"magpie":"routing-group","version":1,"group":{"members":["gone/n"],"classifier":"gone/judge"}}"#)
            .unwrap_err(),
        Error::NoModels(vec!["gone/n".into()])
    );
    for version in [2, 123] {
        assert_eq!(
            s.import(&json!({"magpie":"routing-group","version":version}).to_string())
                .unwrap_err(),
            Error::ShareVersion(version)
        );
    }
    assert!(s.config().groups.is_empty());
}

const SHARED_NAME_WITH_CONTROLS: &str = "  Fa\u{1b}[8m\u{7}s\rt\n\t  o\u{85}n\u{7f}e  ";

fn shared_group_with_name(name: &str) -> String {
    json!({
        "magpie": "routing-group",
        "version": 1,
        "group": {"id": "remote", "name": name, "members": ["a/x"]},
    })
    .to_string()
}

#[test]
fn shared_group_preview_normalizes_the_name_before_checking_collisions() {
    let s = snap(json!({
        "groups": [{"id": "local", "name": "Fa[8mst one", "members": ["a/x"]}],
    }));
    let names = [SHARED_NAME_WITH_CONTROLS, "\u{2003}Fast  lane\u{a0}"].map(|name| {
        s.import(&shared_group_with_name(name))
            .map(|(_, preview)| preview.name)
    });
    assert_eq!(names, [Ok("Fa[8mst one 2".into()), Ok("Fast  lane".into())]);
}

#[test]
fn shared_group_import_persists_the_normalized_name() {
    let sandbox = TestSandbox::new();
    let path = sandbox.path("groups.json");
    let store = GroupFile::create(&path).expect("empty group file");
    let prior = store.snapshot();
    let snapshot = Snapshot::build(sample(), prior.as_ref().clone());
    let saved_name = snapshot
        .import(&shared_group_with_name(SHARED_NAME_WITH_CONTROLS))
        .and_then(|(next, _)| store.replace(&prior.revision(), next))
        .and_then(|_| GroupFile::open(&path))
        .map(|file| file.snapshot().groups.first().map(|g| g.name.clone()));
    let bytes = std::fs::read(&path).expect("group file exists");
    let disk: Value = serde_json::from_slice(&bytes).expect("valid group JSON");
    assert_eq!(
        (saved_name, disk["groups"][0]["name"].as_str()),
        (Ok(Some("Fa[8mst one".into())), Some("Fa[8mst one"))
    );
}
