//! The one list behind every discovery route, as 0.1.17 orders and narrows it.
use super::*;
use moepie_core::catalog::Preferences;
use moepie_gateway::own::models;

#[tokio::test]
async fn small5_subscription_alias_list_and_lookup() {
    let mut provider = moepie_core::providers::ProviderSettings::new("signed");
    provider.account_only = true;
    provider.models.push("solo".into());
    let prefs = Preferences {
        bare_model_ids: true,
        ..Default::default()
    };
    let src = groups::inputs(vec![provider], prefs);
    let snap =
        Snapshot::build_with_accounts(src.clone(), Default::default(), &["signed".into()].into());
    let inv = inventory(&src, &snap, &[]);
    assert!(inv.catalog.lookup("signed/solo").is_none());
    let req = request("/v1/models");
    let c = call(&req, None);
    let rows = body(models::list(c, &inv), 200).await;
    assert_eq!(rows["data"][0]["id"], "signed/solo");
    assert_eq!(rows["data"][1]["id"], "solo");
    let single = body(models::one(c, &inv, "solo"), 200).await;
    assert_eq!(single["id"], "solo");
    assert_eq!(single["owned_by"], "signed");
}

#[tokio::test]
async fn empty_subscription_inventory_keeps_model_only_access_without_a_seat_grant() {
    let mut provider = moepie_core::providers::ProviderSettings::new("signed");
    provider.account_only = true;
    provider.models.extend(["solo".into(), "other".into()]);
    let src = groups::inputs(vec![provider], Preferences::default());
    let snap =
        Snapshot::build_with_accounts(src.clone(), Default::default(), &["signed".into()].into());
    let inv = inventory(&src, &snap, &[]);
    let req = request("/v1/models");
    let mut key = id();
    key.models = vec!["signed/solo".into()];
    let listed = body(models::list(call(&req, Some(&key)), &inv), 200).await;
    assert_eq!(listed["data"][0]["id"], "signed/solo");
    assert_eq!(listed["data"].as_array().unwrap().len(), 1);
    assert_eq!(
        models::one(call(&req, Some(&key)), &inv, "signed/other").status(),
        404
    );
    key.accounts = vec!["signed/specific-seat".into()];
    let listed = body(models::list(call(&req, Some(&key)), &inv), 200).await;
    assert_eq!(listed["data"], json!([]));
    assert_eq!(
        models::one(call(&req, Some(&key)), &inv, "signed/solo").status(),
        404
    );
}

#[tokio::test]
async fn small5_media_and_deciders_use_independent_labels() {
    use moepie_core::catalog::Kind;
    let prefs =
        serde_json::from_value(json!({"plainNames":true,"agentSuffix":{"cli":"id"}})).unwrap();
    let src = groups::inputs(vec![groups::provider("a", &["x"])], prefs);
    let snap = Snapshot::build(src.clone(), Default::default());
    let mut inv = inventory(&src, &snap, &[]);
    let extra = [Kind::Image, Kind::Video, Kind::Decision].map(|kind| {
        let mut e = inv.catalog.lookup("a/x").unwrap().clone();
        e.model.kind = kind;
        e.model.name = if kind == Kind::Video {
            String::new()
        } else {
            "Same".into()
        };
        e.model.plain = "Same".into();
        e.provider_name = "Studio".into();
        e
    });
    inv.extra = &extra;
    let mut req = request("/v1/models");
    for header in [
        "x-magpie-drawers",
        "x-magpie-videomakers",
        "x-magpie-deciders",
    ] {
        req.headers_mut().insert(header, "1".parse().unwrap());
    }
    let v = body(
        models::list(
            Call {
                agent: "cli",
                ..call(&req, None)
            },
            &inv,
        ),
        200,
    )
    .await;
    let rows = v["data"].as_array().unwrap();
    for kind in ["image", "video", "decision"] {
        let row = rows.iter().find(|r| r["kind"] == kind).unwrap();
        if kind == "decision" {
            assert_eq!(row["magpie_label"], "Same");
            assert_eq!(row["native_endpoints"], json!(["/v1/systemone"]));
        } else {
            let name = if kind == "video" { "x" } else { "Same" };
            assert_eq!(row["display_name"], name);
            assert_eq!(row["magpie_label"], format!("{name} · Studio"));
            assert!(row.get("native_endpoints").is_none());
        }
    }
}

#[tokio::test]
async fn fix3_group_rows() {
    for (mode, group, model, mine) in [
        ("on", "x · routing group", "x · a", "Mine · routing group"),
        ("own", "x · routing group", "x · a", "Mine"),
        ("off", "x · routing group", "x", "Mine"),
        (
            "first",
            "Routing group · x",
            "a · x",
            "Routing group · Mine",
        ),
        ("id", "group/g", "a/x", "group/mine"),
    ] {
        let prefs = json!({"agentSuffix":{"cli":mode}});
        let src = groups::inputs(
            vec![groups::provider("a", &["x"])],
            serde_json::from_value(prefs).unwrap(),
        );
        let config = json!({"groups":[{"id":"g","name":"x","members":["a/x"]},
            {"id":"mine","name":"Mine","members":["a/x"]}]});
        let snap = Snapshot::build(src.clone(), serde_json::from_value(config).unwrap());
        let inv = inventory(&src, &snap, &[]);
        for drawers in [false, true] {
            let mut req = request("/v1/models");
            if drawers {
                req.headers_mut()
                    .insert("x-magpie-drawers", "1".parse().unwrap());
            }
            let c = Call {
                agent: "cli",
                ..call(&req, None)
            };
            let v = body(models::list(c, &inv), 200).await;
            for (i, label, name) in [(0, group, "x"), (1, mine, "Mine"), (2, model, "x")] {
                let row = &v["data"][i];
                assert_eq!(row["magpie_label"], label, "{mode} {row}");
                let display = if !drawers && matches!(mode, "id" | "first") {
                    label
                } else {
                    name
                };
                assert_eq!(row["display_name"], display, "{mode} {row}");
                assert_eq!(row.get("native_endpoints").is_some(), i == 2);
            }
            let one = body(models::one(c, &inv, "group/g"), 200).await;
            assert!(one.get("native_endpoints").is_none());
        }
    }
}

#[tokio::test]
async fn fix3_own_labels_disambiguate_groups() {
    let prefs = Preferences {
        plain_own_names: true,
        ..Default::default()
    };
    let src = groups::inputs(
        vec![groups::provider("a", &["x"]), groups::provider("b", &["x"])],
        prefs,
    );
    let config = json!({"groups":[
        {"id":"one","name":"Work","members":["a/x"]},
        {"id":"two","name":"work","members":["b/x"]}
    ]});
    let snap = Snapshot::build(src.clone(), serde_json::from_value(config).unwrap());
    let inv = inventory(&src, &snap, &[]);
    let req = request("/v1/models");
    let rows = body(models::list(call(&req, None), &inv), 200).await;
    assert_eq!(rows["data"][0]["magpie_label"], "Work · routing group");
    assert_eq!(rows["data"][1]["magpie_label"], "work · routing group");
    let auto = inv.find(call(&req, None), "auto/x").unwrap();
    assert_eq!(inv.preferences.labels("", &[auto]), ["x · routing group"]);
}

#[tokio::test]
async fn fix3_lookup_before_client_filters() {
    for prefs in [
        json!({"visible":{"cli":["b"]}}),
        json!({"pickedModels":{"cli":["b/y"]}}),
        json!({"hiddenModels":{"cli":["a/x"]}}),
    ] {
        let mut prefs: Preferences = serde_json::from_value(prefs).unwrap();
        prefs.bare_model_ids = true;
        let src = groups::inputs(
            vec![groups::provider("a", &["x"]), groups::provider("b", &["y"])],
            prefs,
        );
        let snap = Snapshot::build(src.clone(), Default::default());
        let inv = inventory(&src, &snap, &[]);
        let req = request("/v1/models");
        let mut key = id();
        key.models = vec!["b/*".into()];
        for held in [false, true] {
            let c = Call {
                agent: "cli",
                ..call(&req, held.then_some(&key))
            };
            assert_eq!(inv.shown(c).len(), 1);
            for id in ["x", "a/x"] {
                assert_eq!(
                    models::one(c, &inv, id).status(),
                    if held { 404 } else { 200 }
                );
            }
        }
    }
}

#[tokio::test]
async fn fix3_auto_endpoints_and_bare_label() {
    let prefs = Preferences {
        bare_model_ids: true,
        provider_first: true,
        ..Default::default()
    };
    let src = groups::inputs(
        vec![groups::provider("a", &["x"]), groups::provider("b", &["x"])],
        prefs,
    );
    let snap = Snapshot::build(src.clone(), Default::default());
    let inv = inventory(&src, &snap, &[]);
    let req = request("/v1/models");
    let c = call(&req, None);
    for id in ["auto/x", "x"] {
        let row = body(models::one(c, &inv, id), 200).await;
        assert!(row.get("native_endpoints").is_none(), "{row}");
    }
    let v = body(models::list(c, &inv), 200).await;
    let rows = v["data"].as_array().unwrap();
    for row in [&rows[0], rows.last().unwrap()] {
        assert_eq!(row["display_name"], "Routing group · x");
        assert_eq!(row["magpie_label"], row["display_name"]);
        assert!(row.get("native_endpoints").is_none());
    }
}

#[tokio::test]
async fn fix3_display_and_said() {
    let prefs = json!({"providerFirst":true,"modelNames":{"relay/x":"RELAY custom"}});
    let src = groups::inputs(
        vec![groups::provider("relay", &["x", "y"])],
        serde_json::from_value(prefs).unwrap(),
    );
    let snap = Snapshot::build(src.clone(), Default::default());
    let inv = inventory(&src, &snap, &[]);
    let req = request("/v1/models");
    let v = body(models::list(call(&req, None), &inv), 200).await;
    assert_eq!(v["data"][0]["magpie_label"], "RELAY custom");
    assert_eq!(v["data"][1]["display_name"], "relay · y");
}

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
fn named_clients_keep_signed_in_subscriptions_beside_an_unlisting_group() {
    let subscription = |id: &str| {
        let mut p = moepie_core::providers::ProviderSettings::new(id);
        p.account_only = true;
        p.models.push("m".into());
        p
    };
    let mut hidden = subscription("private");
    hidden.discovery.insert(
        "unlisted".into(),
        serde_json::value::to_raw_value(&true).unwrap(),
    );
    let src = groups::inputs(
        vec![
            subscription("codex"),
            groups::provider("api", &["m"]),
            hidden,
            subscription("offline"),
        ],
        Preferences::default(),
    );
    let config = json!({"noAutoGroups":true,"groups":[
        {"id":"team","name":"Team","members":["codex/m","api/m"],"unlists":true}
    ]});
    let snap = Snapshot::build_with_accounts(
        src.clone(),
        serde_json::from_value(config).unwrap(),
        &["codex".into(), "private".into()].into(),
    );
    let req = request("/v1/models");
    let inv = inventory(&src, &snap, &[]);
    let ids = |agent| {
        inv.shown(Call {
            agent,
            ..call(&req, None)
        })
        .into_iter()
        .map(|e| e.id.as_str())
        .collect::<Vec<_>>()
    };
    assert_eq!(ids(""), ["group/team"]);
    assert_eq!(ids("cli"), ["group/team", "codex/m"]);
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
