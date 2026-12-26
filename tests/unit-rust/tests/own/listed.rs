//! The one list behind every discovery route, as 0.1.17 orders and narrows it.
use super::*;
use moepie_core::catalog::Preferences;

fn shown(prefs: Value, config: Value, agent: &str) -> Vec<String> {
    let src = groups::inputs(
        vec![
            groups::provider("a", &["m1", "m2", "m3"]),
            groups::provider("b", &["m1", "n2"]),
            groups::provider("c", &["p1"]),
        ],
        serde_json::from_value::<Preferences>(prefs).unwrap(),
    );
    let snap = Snapshot::build(src.clone(), serde_json::from_value(config).unwrap());
    let req = request("/v1/models");
    let call = Call {
        agent,
        ..call(&req, None)
    };
    inventory(&src, &snap, &[])
        .shown(call)
        .iter()
        .map(|e| e.id.clone())
        .collect()
}

#[test]
fn groups_come_before_models() {
    let config = json!({"groups":[{"id":"mine","name":"Mine","members":["a/m3"]}]});
    for agent in ["", "cli"] {
        assert_eq!(
            shown(json!({}), config.clone(), agent),
            [
                "group/mine",
                "auto/m1",
                "a/m1",
                "a/m2",
                "a/m3",
                "b/m1",
                "b/n2",
                "c/p1"
            ]
        );
    }
}

#[test]
fn a_group_listed_alone_hides_its_members() {
    let config = |off: bool| {
        json!({"noAutoGroups":true,"groups":[
            {"id":"inner","name":"Inner","members":["a/m3"]},
            {"id":"g","name":"G","members":["a/m1:high","group/inner"],"match":["b/*"],"unlists":true,"disabled":off}
        ]})
    };
    // The models it names or matches leave the list, not another group's.
    for agent in ["", "cli"] {
        assert_eq!(
            shown(json!({}), config(false), agent),
            ["group/inner", "group/g", "a/m2", "a/m3", "c/p1"]
        );
    }
    assert_eq!(
        shown(json!({}), config(true), ""),
        [
            "group/inner",
            "a/m1",
            "a/m2",
            "a/m3",
            "b/m1",
            "b/n2",
            "c/p1"
        ]
    );
}

#[test]
fn a_client_narrows_and_orders_groups_like_models() {
    let config = json!({"groups":[
        {"id":"mine","name":"Mine","members":["a/m3"],"family":"relay"},
        {"id":"other","name":"Other","members":["a/m3"]}
    ]});
    let of = |prefs| shown(prefs, config.clone(), "cli");
    // A group answers to its family, its id, group/<id> and auto/<model>,
    // never to the provider of its first member.
    for (name, want) in [
        ("relay", "group/mine"),
        ("Mine", "group/mine"),
        ("group/other", "group/other"),
        ("auto/M1", "auto/m1"),
        ("group/auto-m1", "auto/m1"),
        ("c", "c/p1"),
    ] {
        assert_eq!(of(json!({"visible":{"cli":[name]}})), [want], "{name}");
    }
    let of_a = of(json!({"visible":{"cli":["a"]}}));
    assert_eq!(of_a, ["a/m1", "a/m2", "a/m3"]);
    // An automatic group saved under its old name is the one listed now.
    let picked = of(json!({"pickedModels":{"cli":["group/auto-m1","a/m2"]}}));
    assert_eq!(picked, ["auto/m1", "a/m2"]);
    let hidden = of(json!({"hiddenModels":{"cli":["group/auto-m1","group/mine"]}}));
    assert_eq!(hidden[..2], ["group/other", "a/m1"]);
    // Placing one group brings the others along; the rest keep their places.
    let ordered = of(json!({"orderedModels":{"cli":["group/auto-m1","b/n2"]}}));
    assert_eq!(
        ordered,
        [
            "auto/m1",
            "group/mine",
            "group/other",
            "b/n2",
            "b/m1",
            "a/m1",
            "a/m2",
            "a/m3",
            "c/p1"
        ]
    );
}
