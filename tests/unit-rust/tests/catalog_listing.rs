use moepie_core::{
    catalog::{Kind, Live, Metadata, Model, Preferences, Snapshot},
    providers::{Protocol, ProviderSet, ProviderSettings},
};
use serde_json::{json, value::to_raw_value};
use std::collections::HashMap;

fn model(id: &str) -> Model {
    Model {
        id: id.into(),
        name: id.into(),
        ..Default::default()
    }
}
fn provider(id: &str) -> ProviderSettings {
    let mut p = ProviderSettings::new(id);
    p.endpoints.chat = Some("https://example.invalid/v1".into());
    p.endpoints.responses = p.endpoints.chat.clone();
    p
}
fn build(ps: Vec<ProviderSettings>, prefs: &Preferences, ms: Vec<Model>) -> Snapshot {
    let live = ps
        .iter()
        .map(|p| {
            (
                p.id.clone(),
                Live {
                    models: ms.clone(),
                    ..Default::default()
                },
            )
        })
        .collect::<HashMap<_, _>>();
    Snapshot::build(
        &ProviderSet {
            version: 1,
            providers: ps,
        },
        prefs,
        Metadata::default(),
        &live,
        jiff::Timestamp::UNIX_EPOCH,
    )
    .unwrap()
}
#[test]
fn local_ids_and_user_overrides_keep_wire_and_display_names_separate() {
    let mut p = provider("one");
    p.discovery.insert(
        "contexts".into(),
        to_raw_value(&json!({"*":16000,"alt":4000})).unwrap(),
    );
    let prefs:Preferences=serde_json::from_value(json!({"modelIDs":{"one/alt":"upstream"},"modelWires":{"one/*":"wire-*"},"modelSameAs":{"one/alt":"Claude-Sonnet-4.5"},"modelNames":{"one/alt":"Demo"},"modelImages":{"one/alt":false},"modelOutputs":{"one/*":8000},"modelCompacts":{"one/alt":2000},"modelEfforts":{"one/alt":["high"]},"modelReasonless":{"one/brief":true},"modelAPIs":{"one/alt":"responses"},"modelKinds":{"one/brief":"image"}})).unwrap();
    let mut m = model("upstream");
    m.image_input = Some(true);
    m.efforts = vec!["low".into(), "high".into()];
    m.context = 9000;
    let mut n = m.clone();
    n.id = "brief".into();
    let snap = build(vec![p], &prefs, vec![m, n, model("alt")]);
    assert_eq!(snap.models().len(), 2);
    let e = snap.lookup("one/alt").unwrap();
    assert_eq!(e.original, "upstream");
    assert_eq!(e.upstream, "wire-upstream");
    assert_eq!(e.model.name, "Demo");
    assert_eq!(e.canonical, "claude-sonnet-4-5");
    assert_eq!(
        (
            e.model.context,
            e.model.output,
            e.compact,
            e.published_output()
        ),
        (4000, 8000, 2000, 4000)
    );
    assert_eq!(e.model.efforts, ["high"]);
    assert!(!e.images);
    assert_eq!(e.preferred_api, Some(Protocol::Responses));
    let n = snap.lookup("one/brief").unwrap();
    assert_eq!(n.model.context, 9000);
    assert!(n.reasonless && !n.model.reasoning && n.model.efforts.is_empty());
    assert_eq!(n.model.kind, Kind::Image);
}
#[test]
fn ordered_agent_picks_hide_disabled_entries_and_keep_empty_selections() {
    let mut off = provider("off");
    off.enabled = false;
    let prefs:Preferences=serde_json::from_value(json!({"visible":{"codex":["one","two"]},"pickedModels":{"codex":["one/x","two/x"],"empty":[]},"hiddenModels":{"other":["one/x"]},"orderedModels":{"codex":["two/x"]},"disabledModels":["test-*"],"plainNames":true})).unwrap();
    let snap = build(
        vec![provider("one"), off, provider("two")],
        &prefs,
        vec![model("x"), model("org/test-1")],
    );
    assert_eq!(snap.models().len(), 2);
    assert_eq!(snap.resolve("x").unwrap().id, "one/x");
    let entries = prefs.for_agent(&snap, "codex");
    assert_eq!(prefs.labels("codex", &entries), ["x · two", "x · one"]);
    assert!(prefs.for_agent(&snap, "empty").is_empty());
    assert_eq!(prefs.for_agent(&snap, "other")[0].id, "two/x");
}
#[test]
fn implicit_limits_do_not_clip_manual_picks_or_expand_delisted_ones() {
    let prefs = Preferences {
        default_model_limit: Some(1),
        ..Default::default()
    };
    let mut a = provider("a");
    a.discovery
        .insert("bestInFamily".into(), to_raw_value(&true).unwrap());
    let mut b = provider("b");
    b.models = vec!["manual".into(), "x-1".into()];
    b.discovery
        .insert("pickedFrom".into(), to_raw_value(&["x-1"]).unwrap());
    let mut c = provider("c");
    c.discovery
        .insert("delisted".into(), to_raw_value(&["x-0"]).unwrap());
    let snap = build(
        vec![a, b, c],
        &prefs,
        vec![model("x-1"), model("x-2"), model("z")],
    );
    assert_eq!(snap.listing("a").unwrap().exposed[0].model.id, "x-2");
    assert_eq!(snap.listing("a").unwrap().newest.len(), 2);
    assert_eq!(
        snap.listing("b")
            .unwrap()
            .exposed
            .iter()
            .map(|e| &*e.model.id)
            .collect::<Vec<_>>(),
        ["x-2", "z", "manual", "x-1"]
    );
    assert!(snap.listing("c").unwrap().exposed.is_empty());
}
#[test]
fn command_code_reply_cap_is_subscription_only() {
    let mut m = model("long");
    m.output = 384000;
    let snap = build(
        vec![provider("commandcode"), provider("commandcode-plan")],
        &Preferences::default(),
        vec![m],
    );
    assert_eq!(
        snap.lookup("commandcode/long").unwrap().model.output,
        384000
    );
    assert_eq!(
        snap.lookup("commandcode-plan/long").unwrap().model.output,
        200000
    );
}
