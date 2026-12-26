use moepie_core::{
    catalog::{Entry, Kind, Listed, Live, Metadata, Model, Preferences, Snapshot},
    providers::{Protocol, ProviderSet, ProviderSettings},
};
use serde_json::{json, value::to_raw_value};
use std::collections::HashMap;

fn listed<'a>(prefs: &Preferences, snap: &'a Snapshot, agent: &str) -> Vec<&'a Entry> {
    let entries = snap.models().iter().map(|e| Listed {
        entry: e,
        group: None,
    });
    prefs.for_agent(entries, agent, str::to_owned)
}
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
    p.add_key("test-list", None).unwrap();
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
fn codex_account_does_not_synthesize_ultra_without_native_metadata() {
    let mut p = ProviderSettings::new("alias");
    p.account_only = true;
    p.accounts
        .insert("agent".into(), to_raw_value("codex").unwrap());
    let mut m = model("gpt-6.1-sol");
    m.efforts = vec!["low".into(), "max".into()];
    let s = build(vec![p, provider("api")], &Preferences::default(), vec![m]);
    assert_eq!(
        s.listing("alias").unwrap().available[0].model.efforts,
        ["low", "max"]
    );
    assert_eq!(
        s.listing("api").unwrap().available[0].model.efforts,
        ["low", "max", "ultra"]
    );
}
#[test]
fn an_alias_replaces_an_earlier_row_with_the_same_local_id() {
    let mut prefs = Preferences::default();
    prefs.model_ids.insert("one/short".into(), "long".into());
    let mut alias = model("long");
    alias.context = 8192;
    let mut hidden = model("short");
    hidden.context = 512;
    let s = build(
        vec![provider("one")],
        &prefs,
        vec![hidden, model("keep"), alias],
    );
    let rows = &s.listing("one").unwrap().available;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].model.id, "keep");
    let e = s.lookup("one/short").unwrap();
    assert_eq!(e.original, "long");
    assert_eq!(e.model.context, 8192);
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
    let entries = listed(&prefs, &snap, "codex");
    assert_eq!(prefs.labels("codex", &entries), ["x · two", "x · one"]);
    assert!(listed(&prefs, &snap, "empty").is_empty());
    assert_eq!(listed(&prefs, &snap, "other")[0].id, "two/x");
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
fn unplaced_models_follow_the_last_sorted_sibling_even_if_hidden() {
    let prefs: Preferences = serde_json::from_value(json!({
        "orderedModels": {"cli": ["two/a", "one/a", "two/b", "last/b"]},
        "hiddenModels": {"cli": ["two/b"]}
    }))
    .unwrap();
    let snap = build(
        vec![provider("one"), provider("two"), provider("last")],
        &prefs,
        vec![model("a"), model("b"), model("new")],
    );
    assert_eq!(
        listed(&prefs, &snap, "cli")
            .iter()
            .map(|e| e.id.as_str())
            .collect::<Vec<_>>(),
        [
            "two/a", "one/a", "one/b", "one/new", "two/new", "last/b", "last/a", "last/new"
        ]
    );
}
#[test]
fn drafts_are_inspectable_but_only_ready_providers_publish_bare_ids() {
    let mut draft = provider("draft");
    draft.keys.clear();
    let mut kept = provider("kept");
    kept.discovery
        .insert("unlisted".into(), to_raw_value(&true).unwrap());
    let mut none = provider("none");
    none.discovery
        .insert("noModels".into(), to_raw_value(&true).unwrap());
    let prefs = Preferences::default();
    let mut one = provider("one");
    let mut ps = vec![draft, kept, none, one.clone(), provider("two")];
    let ids = vec![model("x"), model("one/x")];
    let old = build(ps.clone(), &prefs, ids.clone());
    assert_eq!(old.listing("draft").unwrap().available.len(), 2);
    assert_eq!(old.listing("kept").unwrap().exposed.len(), 2);
    assert!(old.listing("none").unwrap().exposed.is_empty());
    assert_eq!(old.models().len(), 4);
    let shown = listed(&prefs, &old, "cli");
    let aliases = old.bare_entries(&shown);
    assert_eq!(aliases.len(), 1);
    assert_eq!((aliases[0].0, aliases[0].1.id.as_str()), ("x", "one/x"));
    assert!(old.bare_entries(&shown[2..]).is_empty());
    one.enabled = false;
    ps[3] = one.clone();
    let new = build(ps.clone(), &prefs, ids.clone());
    assert_eq!(new.resolve("x[1m]").unwrap().id, "two/x");
    one.enabled = true;
    ps[3] = one;
    let restored = build(ps, &prefs, ids);
    assert_eq!(restored.resolve("x").unwrap().id, "one/x");
    assert_eq!(old.resolve("x").unwrap().id, "one/x");
}
#[test]
fn membership_preserves_unlisted_keys_and_local_names_in_a_large_pool() {
    let mut p = provider("pool");
    for i in 0..1000 {
        p.add_key(&format!("test-{i}"), None).unwrap();
    }
    let mut all = model("both");
    all.keys = p.keys.iter().take(900).map(|k| k.id.clone()).collect();
    let mut half = model("half");
    half.keys = all.keys.iter().skip(1).step_by(2).cloned().collect();
    let mut prefs = Preferences::default();
    prefs.model_ids.insert("pool/alias".into(), "half".into());
    let snapshot = build(vec![p.clone()], &prefs, vec![all, half]);
    let list = snapshot.listing("pool").unwrap();
    let entry = snapshot.lookup("pool/alias").unwrap();
    assert_eq!(list.listed_keys.len(), 900);
    assert_eq!(list.plan_keys[0].len(), 1001);
    for (i, key) in p.keys.iter().enumerate() {
        assert_eq!(list.serves(key, entry), i >= 900 || i % 2 == 1);
    }
    p.keys[999].models = Some(vec!["both".into()]);
    assert!(!list.serves(&p.keys[999], entry));
}
#[test]
fn bedrock_and_cline_hints_follow_the_vendor_and_respect_an_api_choice() {
    let mut bedrock = provider("aws");
    bedrock.preset = Some("bedrock-mantle".into());
    bedrock.endpoints.anthropic = bedrock.endpoints.chat.clone();
    bedrock.options.native_compaction = true;
    let mut cline = provider("clinepass");
    cline.preset = Some("clinepass".into());
    cline.options.pin_upstream = true;
    let mut prefs = Preferences::default();
    prefs
        .model_apis
        .insert("aws/other".into(), Protocol::Responses);
    let ids = [
        "us.anthropic.claude-v1",
        "global.openai.gpt-6-luna",
        "openai.gpt-oss-120b",
        "other",
        "cline-pass/deepseek-v4",
        "cline-pass/glm-5.3-flash",
        "cline-free/glm",
    ];
    let s = build(
        vec![bedrock.clone(), cline, provider("other")],
        &prefs,
        ids.into_iter().map(model).collect(),
    );
    let entry = |pid: &str, i: usize| s.lookup(&format!("{pid}/{}", ids[i])).unwrap();
    assert_eq!(entry("aws", 0).model.apis, [Protocol::Messages]);
    assert_eq!(
        entry("aws", 1).model.apis,
        [Protocol::Responses, Protocol::Chat]
    );
    assert_eq!(entry("aws", 2).model.apis, [Protocol::Chat]);
    assert!(!entry("aws", 0).native_compaction(&bedrock));
    assert!(entry("aws", 3).native_compaction(&bedrock));
    bedrock.options.native_compaction = false;
    assert!(!entry("aws", 3).native_compaction(&bedrock));
    assert_eq!(entry("clinepass", 4).cline_maker, Some("deepseek"));
    assert_eq!(entry("clinepass", 5).cline_maker, Some("z-ai"));
    assert!(entry("clinepass", 6).cline_maker.is_none());
    assert!(entry("other", 0).model.apis.is_empty() && entry("other", 4).cline_maker.is_none());
}
#[test]
fn zen_offers_are_scoped_to_the_gateway_and_do_not_shadow_go() {
    let go = ProviderSettings::from_preset("opencode-go", None).unwrap();
    let mut copy = provider("custom");
    copy.discovery = go.discovery.clone();
    let mut schedule = moepie_core::catalog::Schedule::default();
    let now = jiff::Timestamp::UNIX_EPOCH;
    assert!(schedule.list_due(&go, None, now));
    assert!(!schedule.list_due(&copy, None, now));
    let set = ProviderSet {
        version: 1,
        providers: vec![go, copy],
    };
    let db=Metadata::parse(br#"{
        "opencode-go":{"models":{"own-free":{"cost":{"input":1}},"retired":{"status":"deprecated"}}},
        "opencode":{"models":{"extra-free":{"provider":{"npm":"@ai-sdk/anthropic"}},"own-free":{},"gone-free":{"status":"deprecated"},"paid":{"cost":{"input":1}}}}
    }"#,None).unwrap();
    let live = Live {
        models: vec![model("own-free"), model("retired")],
        ..Default::default()
    };
    let s = Snapshot::build(
        &set,
        &Preferences::default(),
        db,
        &HashMap::from([
            ("opencode-go".into(), live.clone()),
            ("custom".into(), live),
        ]),
        now,
    )
    .unwrap();
    let l = s.listing("opencode-go").unwrap();
    assert_eq!(l.available.len(), 2);
    assert!(!l.available[0].zen_free);
    assert_eq!(l.available[1].original, "extra-free");
    assert!(l.available[1].zen_free);
    assert_eq!(l.available[1].model.apis, [Protocol::Messages]);
    assert_eq!(
        s.listing("custom").unwrap().available[1].original,
        "retired"
    );
}
#[test]
fn rename_moves_all_model_maps_and_reset_keeps_unrelated_overrides() {
    let mut prefs: Preferences = serde_json::from_value(json!({
        "modelNames":{"old/a":"Alias"}, "modelIDs":{"old/a":"up"},
        "modelWires":{"old/*":"wire-*"}, "modelSameAs":{"old/a":"canonical"},
        "modelAPIs":{"old/a":"chat"}, "modelKinds":{"old/a":"video"},
        "modelPrices":{"old/a":{"input":1}}, "modelImages":{"old/a":false},
        "modelCompacts":{"old/a":34}, "modelOutputs":{"old/a":32},
        "modelEfforts":{"old/a":["low"]}, "modelReasonless":{"old/b":true},
        "pickedModels":{"cli":["old/a","older/b"]}, "fastPicks":{"cli":["old/a"]},
        "visible":{"cli":["old"]}
    }))
    .unwrap();
    prefs.rename_provider("old", "new");
    let json = serde_json::to_value(&prefs).unwrap();
    let mut count = 0;
    for (field, map) in json.as_object().unwrap() {
        if field.starts_with("model") {
            count += 1;
            assert!(
                map.as_object()
                    .unwrap()
                    .keys()
                    .next()
                    .unwrap()
                    .starts_with("new/"),
                "{field}"
            );
        }
    }
    assert_eq!(count, 12);
    assert_eq!(prefs.visible["cli"], ["old"]);
    assert_eq!(prefs.fast_picks["cli"], ["new/a"]);
    assert_eq!(prefs.picked_models["cli"], ["new/a", "older/b"]);
    let mut p = provider("new");
    p.discovery.insert(
        "contexts".into(),
        to_raw_value(&json!({"a":55,"*":100})).unwrap(),
    );
    assert_eq!(
        prefs.reset_spec(&mut p, "a").unwrap(),
        ["context", "output", "vision", "reasoning"]
    );
    assert!(prefs.reset_spec(&mut p, "a").unwrap().is_empty());
    assert_eq!(prefs.reset_spec(&mut p, "b").unwrap(), ["reasoning"]);
    assert_eq!(prefs.upstream("new", "a"), "wire-up");
    assert_eq!(prefs.model_compacts["new/a"], 34);
    assert_eq!(p.discovery["contexts"].get(), r#"{"*":100}"#);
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
