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
fn ultra_requires_max_and_is_never_duplicated() {
    let prefs = from_value(json!({"modelEfforts":{"p/gpt-6-astra":["high","max"]}})).unwrap();
    let inputs = inputs(vec![provider("p", &["gpt-6-astra"])], prefs);
    let config = from_value(json!({"groups":[
        {"id":"all","members":["p/gpt-6-astra"]},
        {"id":"cap","members":["p/gpt-6-astra"],"levels":["high"]},
        {"id":"top","members":["p/gpt-6-astra"],"levels":["max"]}
    ]}))
    .unwrap();
    let snapshot = Snapshot::build(inputs, config);
    let entries = snapshot.entries();
    assert_eq!(entries[0].entry.model.efforts, ["high", "max", "ultra"]);
    assert_eq!(entries[1].entry.model.efforts, ["high"]);
    assert_eq!(entries[2].entry.model.efforts, ["max", "ultra"]);
    assert!(!entries[1].agents_v2);
    assert!(entries[2].agents_v2);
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
    let p=from_value(json!({"modelEfforts":{"a/x":["low","high"],"a/y":["medium"]},"modelReasonless":{"a/y":true}})).unwrap();
    let i = inputs(vec![provider("a", &["x", "y"])], p);
    assert!(i.catalog.lookup("a/y").unwrap().reasonless);
    let s = Snapshot::build(
        i,
        from_value(json!({"groups":[{"id":"quiet","members":["a/x","a/y:medium+high"]}]})).unwrap(),
    );
    assert_eq!(s.entries()[0].shared, ["low", "high"]);
    assert!(s.entries()[0].entry.model.reasoning);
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
    let mut i = data();
    let live=from_value(json!({"a":{"models":[{"id":"x","defaultEffort":"low"},{"id":"y","defaultEffort":"high"}]}})).unwrap();
    i.catalog = catalog::Snapshot::build(
        &i.providers,
        &i.preferences,
        Default::default(),
        &live,
        i.now,
    )
    .unwrap()
    .into();
    assert_eq!(i.catalog.lookup("a/x").unwrap().model.default_effort, "low");
    assert_eq!(
        i.catalog.lookup("a/y").unwrap().model.default_effort,
        "high"
    );
    let s = Snapshot::build(
        i,
        from_value(json!({"groups":[{"id":"mixed","members":["a/x","a/y"]}]})).unwrap(),
    );
    assert!(s.entries()[0].entry.model.default_effort.is_empty());
}
#[test]
fn ruled_capabilities() {
    let s = Snapshot::build(data(), Config::default());
    let run = |rules| {
        let g = group(json!({"id":"g","members":["a/x","a/y"],"rules":rules}));
        let mut m = catalog::Model {
            context: 32000,
            ..Default::default()
        };
        s.apply_rules(&g, &s.members_of(&g), &mut m);
        (m.context, m.images)
    };
    assert_eq!(
        run(json!([{"use":"a/y","tokens":32000},{"use":"a/y","images":true}])),
        (96000, true)
    );
    for rules in [
        json!([{"use":"a/y","tokens":32001}]),
        json!([{"use":"a/y","more":["a/x"],"tokens":1}]),
        json!([{"use":"a/y","tokens":1,"intent":"code"}]),
        json!([{"use":"a/x","agents":["cli"]},{"use":"a/y","tokens":1},{"use":"a/y","images":true}]),
        json!([{"use":"a/y","more":["a/x"],"images":true}]),
        json!([{"use":"gone/z","agents":["a"]},{"use":"a/y","images":true}]),
    ] {
        assert_eq!(run(rules), (32000, false))
    }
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
fn protocol(
    preset: Option<&str>,
    chat: &str,
    responses: &str,
    model: &str,
) -> (Option<Protocol>, bool) {
    let mut p = provider("test", &[model]);
    p.preset = preset.map(str::to_owned);
    p.endpoints.chat = Some(format!("https://{chat}/v1"));
    p.endpoints.responses = Some(format!("https://{responses}/v1"));
    let s = Snapshot::build(
        inputs(vec![p], Default::default()),
        from_value(json!({"groups":[{"id":"g","members":[format!("test/{model}")]}]})).unwrap(),
    );
    (
        s.entries()[0].entry.preferred_api,
        s.can_fast("test", model),
    )
}
#[test]
fn codex_protocol() {
    assert_eq!(
        protocol(None, "relay.invalid", "api.openai.com", "codex-mini-latest"),
        (Some(Protocol::Responses), false)
    );
    assert_eq!(
        protocol(None, "relay.invalid", "other.invalid", "codex-mini-latest"),
        (None, false)
    );
}
#[test]
fn azure_protocol() {
    for (preset, chat, responses) in [
        (None, "relay.invalid", "lab.cognitiveservices.azure.com"),
        (None, "lab.openai.azure.com", "relay.invalid"),
        (None, "lab.services.ai.azure.com", "relay.invalid"),
        (Some("azure"), "relay.invalid", "relay.invalid"),
    ] {
        assert_eq!(
            protocol(preset, chat, responses, "gpt-demo").0,
            Some(Protocol::Responses)
        );
        assert_eq!(protocol(preset, chat, responses, "other").0, None);
    }
    assert_eq!(
        protocol(
            None,
            "lab.openai.azure.com.invalid",
            "relay.invalid",
            "gpt-demo"
        )
        .0,
        None
    );
}
#[test]
fn azure_requires_a_label_boundary() {
    for suffix in [
        "openai.azure.com",
        "cognitiveservices.azure.com",
        "services.ai.azure.com",
    ] {
        for host in [suffix.to_owned(), format!("fake{suffix}")] {
            assert_eq!(
                protocol(None, &host, "relay.invalid", "gpt-demo").0,
                None,
                "{host}"
            );
            assert_eq!(
                protocol(None, "relay.invalid", &host, "gpt-demo").0,
                None,
                "{host}"
            );
        }
        assert_eq!(
            protocol(None, "relay.invalid", &format!("lab.{suffix}"), "gpt-demo").0,
            Some(Protocol::Responses)
        );
    }
}

fn with_discovery(mut i: Inputs, live: serde_json::Value, groups: serde_json::Value) -> Snapshot {
    i.catalog = catalog::Snapshot::build(
        &i.providers,
        &i.preferences,
        Default::default(),
        &from_value(live).unwrap(),
        i.now,
    )
    .unwrap()
    .into();
    Snapshot::build(i, from_value(json!({"groups":groups})).unwrap())
}

#[test]
fn bedrock_oss_with_both_protocols() {
    let mut p = provider("aws", &["openai.gpt-oss-20b", "openai.gpt-demo"]);
    // The Bedrock preset ignores live discovery. Match by host instead so
    // both models reach the group's preference check with both APIs enabled.
    p.endpoints.chat = Some("https://bedrock-runtime.example.amazonaws.com/openai/v1".into());
    p.endpoints.responses = p.endpoints.chat.clone();
    let s = with_discovery(
        inputs(vec![p], Default::default()),
        json!({"aws":{"models":[
            {"id":"openai.gpt-oss-20b","apis":["chat","responses"]},
            {"id":"openai.gpt-demo","apis":["chat","responses"]}
        ]}}),
        json!([
            {"id":"oss","members":["aws/openai.gpt-oss-20b"]},
            {"id":"gpt","members":["aws/openai.gpt-demo"]}
        ]),
    );
    for entry in s.entries() {
        assert_eq!(entry.endpoints, [Protocol::Chat, Protocol::Responses]);
    }
    assert_eq!(s.entries()[0].entry.preferred_api, None);
    assert_eq!(
        s.entries()[1].entry.preferred_api,
        Some(Protocol::Responses)
    );
}

#[test]
fn context_override_follows_the_winning_window() {
    for (context, expected) in [(32000, true), (64000, true), (96000, false)] {
        let mut a = provider("a", &["x"]);
        a.discovery.insert(
            "contexts".into(),
            serde_json::value::to_raw_value(&json!({"x":64000})).unwrap(),
        );
        let s = with_discovery(
            inputs(vec![a, provider("b", &["x"])], Default::default()),
            json!({"b":{"models":[{"id":"x","context":context}]}}),
            json!([{"id":"ab","members":["a/x","b/x"]},{"id":"ba","members":["b/x","a/x"]}]),
        );
        for id in ["ab", "ba", "auto-x"] {
            let e = &s.entries().iter().find(|e| e.group == id).unwrap().entry;
            assert_eq!(
                (e.model.context, e.context_set),
                (64000.max(context), expected),
                "{id} {context}"
            );
        }
    }
}

#[test]
fn always_thinks_requires_every_member() {
    for first in [false, true] {
        for later in [false, true] {
            let s = with_discovery(
                inputs(
                    vec![provider("a", &["x"]), provider("b", &["x"])],
                    Default::default(),
                ),
                json!({"a":{"models":[{"id":"x","alwaysThinks":first}]},"b":{"models":[{"id":"x","alwaysThinks":later}]}}),
                json!([{"id":"first","members":["a/x"]},{"id":"both","members":["a/x","b/x"]}]),
            );
            let thinks = |id: &str| {
                s.entries()
                    .iter()
                    .find(|e| e.group == id)
                    .unwrap()
                    .entry
                    .model
                    .always_thinks
            };
            assert_eq!(thinks("first"), first);
            assert_eq!(thinks("both"), first && later);
            assert_eq!(thinks("auto-x"), first && later);
        }
    }
}

#[test]
fn bedrock_protocol() {
    for (preset, chat) in [
        (Some("bedrock"), "relay.invalid"),
        (Some("bedrock-mantle"), "relay.invalid"),
        (None, "bedrock-runtime.example.amazonaws.com"),
        (None, "bedrock-mantle.example.api.aws"),
    ] {
        assert_eq!(
            protocol(preset, chat, "relay.invalid", "us.openai.gpt-demo").0,
            Some(Protocol::Responses)
        );
        assert_eq!(
            protocol(preset, chat, "relay.invalid", "openai.gpt-oss-20b").0,
            None
        );
    }
    assert_eq!(
        protocol(
            None,
            "relay.invalid",
            "bedrock-other.invalid",
            "openai.gpt-demo"
        )
        .0,
        None
    );
}
