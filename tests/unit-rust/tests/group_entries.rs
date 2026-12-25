pub mod groups;
use groups::*;
use moepie_core::{
    catalog::{self, Preferences},
    providers::Protocol,
    routes::groups::*,
};
use serde_json::{from_value, json};

fn data() -> Inputs {
    let mut a = provider("a", &["x", "y"]);
    a.discovery.insert(
        "contexts".into(),
        serde_json::value::to_raw_value(&json!({"x":32000,"y":96000})).unwrap(),
    );
    let p:Preferences=from_value(json!({"modelEfforts":{"a/x":["low","high"],"a/y":["medium","high"]},"modelOutputs":{"a/x":4000,"a/y":10000},"modelImages":{"a/y":true}})).unwrap();
    inputs(vec![a, provider("b", &["z"])], p)
}
fn entries(v: serde_json::Value) -> Vec<GroupEntry> {
    Snapshot::build(data(), from_value(json!({"groups":v})).unwrap())
        .entries()
        .to_vec()
}
#[test]
fn entry_reasoning() {
    let e = entries(json!([
    {"id":"both","members":["a/x","a/y","b/z"],"levels":["medium"]},
    {"id":"nested","members":["group/both"]},
    {"id":"fixed","members":["a/x:high","a/y:low"]},
    {"id":"none","members":["b/z"]},
    {"id":"choice","members":["a/y:low+medium","a/x"]}
    ]));
    assert_eq!(e[0].shared, ["high"]);
    assert_eq!(e[0].entry.model.efforts, ["medium"]);
    assert_eq!(e[1].shared, ["medium"]);
    assert_eq!(e[2].shared, ["low", "high"]);
    assert!(!e[3].entry.model.reasoning);
    assert_eq!(e[4].shared, ["low"]);
    assert!(e[0].entry.model.reasoning);
}
#[test]
fn entry_capabilities() {
    let e = entries(
        json!([{"id":"both","members":["a/x","a/y"]},{"id":"least","context":-1,"members":["a/x","a/y","b/z"]},{"id":"set","members":["a/x"],"context":400000}]),
    );
    assert_eq!(e[0].entry.model.context, 96000);
    assert_eq!(e[1].entry.model.context, 32000);
    assert_eq!(e[2].entry.model.context, 400000);
    assert_eq!(e[0].entry.model.output, 10000);
    assert!(e[0].entry.images && e[1].entry.context_set);
    assert_eq!(e[0].icons, [""]);
    let mut i = data();
    let live=from_value(json!({"a":{"models":[{"id":"x","alwaysThinks":true,"dynamicTools":true,"defaultEffort":"high","reasoning":true},{"id":"y","alwaysThinks":true,"dynamicTools":true,"defaultEffort":"high","reasoning":true}]}})).unwrap();
    i.catalog = catalog::Snapshot::build(
        &i.providers,
        &i.preferences,
        Default::default(),
        &live,
        i.now,
    )
    .unwrap()
    .into();
    let s=Snapshot::build(i,from_value(json!({"groups":[{"id":"all","members":["a/x","a/y"]},{"id":"some","members":["a/x","b/z"]}]})).unwrap());
    let m = &s.entries()[0].entry.model;
    assert!(m.always_thinks && m.dynamic_tools);
    assert_eq!(m.default_effort, "high");
    assert!(!s.entries()[1].entry.model.always_thinks);
}
#[test]
fn ruled_capabilities() {
    let e = entries(
        json!([{"id":"long","members":["a/x","a/y"],"rules":[{"use":"a/y","tokens":1000}]},{"id":"multi","members":["a/x","a/y"],"rules":[{"use":"a/y","more":["a/x"],"images":true}],"context":-1}]),
    );
    assert_eq!(e[0].entry.model.context, 96000);
    assert_eq!(e[1].entry.model.context, 32000);
    assert!(e[1].entry.images);
}
#[test]
fn entry_protocols() {
    let mut a = provider("a", &["x"]);
    a.endpoints.responses = a.endpoints.chat.take();
    let mut b = provider("b", &["x"]);
    b.endpoints.responses = b.endpoints.chat.clone();
    let i = inputs(vec![a, b, provider("c", &["z"])], Default::default());
    let s=Snapshot::build(i,from_value(json!({"groups":[{"id":"mixed","members":["a/x","c/z"]},{"id":"both","members":["b/x"]}]})).unwrap());
    let get = |id: &str| s.entries().iter().find(|g| g.group == id).unwrap();
    assert_eq!(get("auto-x").entry.preferred_api, Some(Protocol::Responses));
    assert_eq!(get("auto-x").endpoints, [Protocol::Responses]);
    assert!(get("mixed").endpoints.is_empty());
    assert_eq!(get("mixed").entry.preferred_api, None);
    assert_eq!(get("both").endpoints, [Protocol::Chat, Protocol::Responses]);
    assert_eq!(get("both").entry.preferred_api, None);
}
