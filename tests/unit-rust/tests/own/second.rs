use super::*;
use moepie_core::{catalog::Preferences, usage::UsageView};
use moepie_gateway::{live::Generation, ollama, plan};
use own::{models, quotas};
use std::{cell::RefCell, sync::Arc};

#[tokio::test]
async fn bare_matches_routing() {
    let src = groups::inputs(
        vec![
            groups::provider("a", &["x"]),
            groups::provider("b", &["x", "a/x", "c/x"]),
        ],
        Preferences {
            bare_model_ids: true,
            ..Default::default()
        },
    );
    let manual = json!({"groups":[{"id":"x","name":"manual","members":["b/x"]}]});
    let single = json!({"noAutoGroups":true});
    for (cfg, name, grants, target, listed) in [
        (json!({}), "x", vec![], "group/auto-x", true),
        (manual, "x", vec![], "group/x", true),
        (json!({}), "x", vec!["group/auto-x"], "group/auto-x", false),
        (single.clone(), "x", vec!["b/x"], "a/x", false),
        (single.clone(), "x", vec!["a/x"], "a/x", true),
        (single.clone(), "a/x", vec!["b/a/x"], "a/x", false),
        (single, "c/x", vec!["b/c/x"], "b/c/x", true),
    ] {
        let generation = Generation {
            settings: Arc::default(),
            serial: 1,
            local_inputs: src.providers.clone(),
            providers: src.providers.clone(),
            catalog: src.catalog.clone(),
            groups: Arc::new(Snapshot::build(
                src.clone(),
                serde_json::from_value(cfg).unwrap(),
            )),
            prices: UsageView::default().prices,
        };
        let query = plan::Query {
            model: name,
            protocol: moepie_protocol::Protocol::Chat,
            pin: "",
            request: None,
        };
        let found = plan::resolve(&generation, &plan::Directory::new(&generation), &query).unwrap();
        let snap = &generation.groups;
        let route = if found.root.is_some() {
            found.target
        } else {
            let (p, m) = snap.resolve(&found.target).unwrap();
            format!("{p}/{m}")
        };
        assert_eq!(route, target);
        let inv = inventory(&src, snap, &[]);
        let mut key = id();
        key.models = grants.into_iter().map(String::from).collect();
        let req = post("/api/show", b"");
        let c = call(&req, Some(&key));
        let data = body(models::list(c, &inv), 200).await;
        assert_eq!(
            data["data"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["id"] == name),
            listed,
            "{name} {target} {data}"
        );
        let code = if listed { 200 } else { 404 };
        let one = body(models::one(c, &inv, name), code).await;
        if listed {
            assert_eq!(one["id"], name);
            assert_eq!(snap.canonical_ref(&inv.find(c, name).unwrap().id), target);
        }
        let input = serde_json::to_vec(&json!({"model":name})).unwrap();
        assert_eq!(
            ollama::show(call(&post("/api/show", &input), Some(&key)), &inv).status(),
            code
        );
    }
}
#[test]
fn group_recovery() {
    let mut p = groups::provider("judge", &["special"]);
    p.endpoints = Default::default();
    p.decide = Some("https://judge.invalid".into());
    let mut src = groups::inputs(
        vec![groups::provider("a", &["x", "y"]), p],
        Preferences {
            disabled_models: vec!["a/x".into()],
            ..Default::default()
        },
    );
    src.defaults.fallback = vec!["group/nested".into(), "group/before".into()];
    let recovered = std::cell::Cell::new(false);
    let snap = Snapshot::build_observed(
        src.clone(),
        serde_json::from_value(json!({"groups":[
            {"id":"empty","members":["a/x"],"former":["before"]},
            {"id":"nested","members":["group/empty"]},
            {"id":"hidden","hidden":true,"members":["a/x"]},
            {"id":"decision","members":["judge/special"]}
        ]}))
        .unwrap(),
        &Default::default(),
        || recovered.set(true),
    );
    assert!(recovered.get());
    let policy = own::disabled::Policy {
        preferences: Some(&src.preferences),
        all: &src.catalog,
        groups: &snap,
    };
    for name in ["group/before", "group/nested"] {
        assert!(
            policy
                .denied(own::disabled::Check::Requested(name))
                .unwrap()
                .contains("group")
        );
    }
    assert!(snap.find("group/hidden").is_none());
    assert!(snap.entries().is_empty());
    assert!(snap.fallbacks("a").is_empty());
    assert!(!src.catalog.listing("judge").unwrap().exposed.is_empty());
    assert!(
        src.catalog
            .listing("judge")
            .unwrap()
            .exposed
            .iter()
            .all(|e| e.model.kind == moepie_core::catalog::Kind::Decision)
    );
    assert!(!snap.disabled_out(snap.find("group/decision").unwrap().0));
}
#[test]
fn no_recovery_for_hidden_or_disabled() {
    let src = groups::inputs(
        vec![groups::provider("a", &["x", "y"])],
        Preferences {
            disabled_models: vec!["a/x".into()],
            ..Default::default()
        },
    );
    let config = json!({"groups":[
        {"id":"off","disabled":true,"members":["a/x"]},
        {"id":"hide","hidden":true,"members":["a/x"]},
        {"id":"live","members":["a/y"]}
    ]});
    let snap = Snapshot::build_observed(
        src,
        serde_json::from_value(config).unwrap(),
        &Default::default(),
        || panic!("unfiltered expansion for a hidden or disabled group"),
    );
    assert_eq!(snap.entries().len(), 1);
    assert_eq!(snap.entries()[0].entry.id, "group/live");
}
#[derive(Default)]
struct Cards {
    checks: RefCell<Vec<String>>,
    log: RefCell<Vec<String>>,
}
impl quotas::Source for Cards {
    fn read(&self, _: quotas::Read<'_>) -> Vec<Value> {
        vec![
            json!({"provider":"a","user":"Alice"}),
            json!({"provider":"forward","from":"other"}),
        ]
    }
    fn remote(&self, p: &str) -> bool {
        self.checks.borrow_mut().push(p.into());
        p == "remote"
    }
    fn refresh(&self, p: &str, user: &str) {
        self.log.borrow_mut().push(format!("{p}/{user}"));
    }
}
#[test]
fn refresh_uses_local_provider() {
    let src = groups::inputs(
        ["a", "cold", "remote", "forward"]
            .iter()
            .map(|p| groups::provider(p, &["x"]))
            .collect(),
        Default::default(),
    );
    let snap = Snapshot::build(src.clone(), Default::default());
    let inv = inventory(&src, &snap, &[]);
    let mut key = id();
    key.quotas = true;
    key.models = vec![
        "a/*".into(),
        "remote/*".into(),
        "cold/*".into(),
        "forward/*".into(),
    ];
    let cards = Cards::default();
    let gap = quotas::Cooldown::default();
    let start = tokio::time::Instant::now();
    let run = |p: &str, who| {
        quotas::refresh(
            call(&post(&format!("/quotas/refresh?provider={p}"), b""), who),
            &inv,
            &cards,
            start,
            &gap,
        )
        .status()
    };
    assert_eq!(run("remote", Some(&key)), 403);
    assert_eq!(cards.checks.borrow().as_slice(), ["remote"]);
    assert_eq!(run("remote", None), 400);
    assert_eq!(run("forward", Some(&key)), 403);
    assert_eq!(run("forward", None), 200);
    assert_eq!(run("cold", Some(&key)), 200);
    assert_eq!(run("absent", None), 200);
    assert_eq!(cards.log.borrow().as_slice(), ["cold/"]);

    assert_eq!(run("a&user=%20", Some(&key)), 200);
    assert_eq!(run("cold", None), 200);
    assert_eq!(run("cold&user=other", None), 200);
    assert_eq!(cards.log.borrow().as_slice(), ["cold/", "a/Alice"]);
}
