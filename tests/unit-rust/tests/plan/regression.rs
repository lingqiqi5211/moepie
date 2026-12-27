use super::*;

fn capped() -> Budget {
    Budget {
        spent: 5.,
        limit: 5.,
        renew_ms: Some(60_000),
        ..Default::default()
    }
}

fn listed(models: Vec<catalog::Model>) -> Fixture {
    let mut a = provider("a", &[]);
    a.keys[0].id = "one".into();
    let live = catalog::Live {
        models,
        ..Default::default()
    };
    Fixture::with_live(
        vec![a, provider("b", &["y"])],
        json!({"groups":[{"id":"team","members":["a/x","b/y"],"affinity":"strict"}]}),
        Preferences::default(),
        (&[], Defaults::default()),
        &[("a".into(), live)].into(),
    )
}

#[test]
fn strict_unlisted_owner_stays_held() {
    let model = |id: &str, key: &str| catalog::Model {
        id: id.into(),
        name: id.into(),
        keys: vec![key.into()],
        ..Default::default()
    };
    let mut f = listed(vec![model("x", "former"), model("other", "one")]);
    let entry = f.generation.groups.lookup("a/x").unwrap();
    let p = f.generation.providers.get("a").unwrap();
    assert!(
        !f.generation
            .catalog
            .listing("a")
            .unwrap()
            .serves(&p.keys[0], entry)
    );
    let owner = f.run("a/x").unwrap().order.remove(0);
    assert_eq!(owner.row.key, "a#one");
    let session = Session::identify(&Default::default(), b"{}", &Request::default());
    let table = Affinity::default();
    table.remember(
        session.key("", "group/team"),
        &owner,
        Completion {
            now: 0,
            turn: 1,
            usage: &Usage::default(),
            stood_in: false,
        },
    );
    f.readings.budgets.insert("a".into(), capped());
    let mut v = f.view();
    v.session = Some((&session, &table));
    let e = plan(&f.generation, &mut Scheduler::default(), &v, &query("team"))
        .err()
        .expect("strict must not switch to b");
    assert_eq!((e.status, e.retry_after), (429, Some(61)));
    assert_eq!(e.left[0].key, "a#one");
}

#[test]
fn budget_pins_keep_every_eligible_key_and_one_explanation() {
    let mut a = provider("a", &["x"]);
    a.add_key("second", None).unwrap();
    for (k, id) in a.keys.iter_mut().zip(["first", "second"]) {
        k.id = id.into();
        k.label = Some(id.into());
    }
    let mut f = Fixture::build(
        vec![a, provider("b", &["y"])],
        json!({"groups":[{"id":"team","members":["a/x","b/y"]},{"id":"only","members":["a/x"]}]}),
        Preferences::default(),
    );
    for unread in [false, true] {
        f.readings.budgets.insert(
            "a".into(),
            Budget {
                unread,
                renew_ms: Some(95_000),
                ..capped()
            },
        );
        let until = if unread { 60_000 } else { 95_000 };
        let reason = if unread { "budget unread" } else { "budget" };
        for pin in ["first", "a#first", "second", "a#second"] {
            let q = Query {
                pin,
                ..query("team")
            };
            let e = plan(&f.generation, &mut Scheduler::default(), &f.view(), &q)
                .err()
                .unwrap();
            assert_eq!(
                (e.status, e.recover_at_ms),
                (429, Some(until)),
                "{pin} {e:?}"
            );
            let prefix = if unread {
                "budget unknown"
            } else {
                "budget reached"
            };
            assert!(
                e.message
                    .starts_with(&format!("X-Magpie-Account: {prefix}"))
            );
        }
        let e = f.refusal("group/only");
        assert_eq!(e.left.len(), 2);
        assert!(
            e.left
                .iter()
                .all(|l| l.detail == reason && l.until_ms == Some(until))
        );
        assert_eq!(
            e.message
                .matches(if unread { "budget of" } else { "has spent $" })
                .count(),
            1,
            "{}",
            e.message
        );
    }
}

#[test]
fn a_budget_preserves_model_exclusions_and_plan_fallback() {
    let mut p = ProviderSettings::from_preset("volcengine", None).unwrap();
    p.models = vec!["api-only".into()];
    p.add_key("coding", None).unwrap();
    let id = p.add_key("metered", None).unwrap();
    p.set_key_plan(&id, Some("api")).unwrap();
    p.keys[1].models = Some(vec!["other".into()]);
    let mut f = Fixture::build(vec![p], json!({}), Preferences::default());
    let owner = f.run("volcengine/api-only").unwrap().order.remove(0);
    f.readings.budgets.insert("volcengine".into(), capped());
    let e = f.refusal("volcengine/api-only");
    assert_eq!(e.status, 429);
    assert!(
        e.left
            .iter()
            .any(|l| l.key == owner.row.key && l.detail == "budget")
    );
    assert!(
        e.left
            .iter()
            .any(|l| l.key == format!("volcengine#{id}") && l.detail == "barred")
    );
}

#[test]
fn a_budget_holds_only_the_keys_that_would_have_served() {
    let refusal = |f: &Fixture, model: &str, pin: &str| {
        let q = Query {
            pin,
            ..query(model)
        };
        let e = plan(&f.generation, &mut Scheduler::default(), &f.view(), &q)
            .err()
            .unwrap_or_else(|| panic!("{model} is served by {pin}"));
        (e.status, e.message)
    };
    // The coding plan lacks this model, so only the metered key serves it.
    let mut p = ProviderSettings::from_preset("volcengine", None).unwrap();
    p.models = vec!["api-only".into()];
    p.add_key("coding", None).unwrap();
    let id = p.add_key("metered", None).unwrap();
    p.set_key_plan(&id, Some("api")).unwrap();
    let planless = format!("volcengine#{}", p.keys[0].id);
    let metered = format!("volcengine#{id}");
    let team = |first: &str| json!({"groups":[{"id":"team","members":[first,"b/y"]}]});
    let plans = Fixture::build(
        vec![p, provider("b", &["y"])],
        team("volcengine/api-only"),
        Preferences::default(),
    );

    let mut a = provider("a", &[]);
    a.add_key("second", None).unwrap();
    for (k, id) in a.keys.iter_mut().zip(["listed", "unlisted"]) {
        k.id = id.into();
        k.label = Some(id.into());
    }
    let model = |id: &str, key: &str| catalog::Model {
        id: id.into(),
        name: id.into(),
        keys: vec![key.into()],
        ..Default::default()
    };
    let live = catalog::Live {
        models: vec![model("x", "listed"), model("other", "unlisted")],
        ..Default::default()
    };
    let lists = Fixture::with_live(
        vec![a, provider("b", &["y"])],
        team("a/x"),
        Preferences::default(),
        (&[], Defaults::default()),
        &[("a".into(), live)].into(),
    );
    for (mut f, model, out, status, serving) in [
        (
            plans,
            "volcengine/api-only",
            planless.as_str(),
            404,
            metered.as_str(),
        ),
        (lists, "a/x", "unlisted", 400, "listed"),
    ] {
        let before = refusal(&f, "team", out);
        assert_eq!(before.0, status, "{}", before.1);
        let provider = model.split_once('/').unwrap().0;
        f.readings.budgets.insert(provider.into(), capped());
        assert_eq!(refusal(&f, "team", out), before);
        if status == 404 {
            // Both unnamed keys have identical masks. Keep their distinct,
            // reusable pins in the same order across the budget transition.
            let providers = &f.generation.providers;
            let b = providers.get("b").unwrap().keys[0].legacy_fingerprint();
            let api = providers.get("volcengine").unwrap().keys[1].legacy_fingerprint();
            assert_eq!(
                before.1,
                format!(
                    "X-Magpie-Account: no account {out:?} serves this model; its accounts are b/{b}, volcengine/{api}"
                )
            );
        }
        assert_eq!(refusal(&f, "team", serving).0, 429);
        // The key left out must not step in for the one the budget holds. The
        // provider asked by itself falls back to the group's other member.
        for asked in ["team", model] {
            let served = f.run(asked).unwrap().order;
            assert!(served.iter().all(|c| c.provider.id == "b"), "{asked}");
        }
    }
}

#[test]
fn restricted_decision_model_is_redacted() {
    let f = listed(vec![catalog::Model {
        id: "decider".into(),
        name: "decider".into(),
        kind: catalog::Kind::Decision,
        ..Default::default()
    }]);
    let mut who = identity();
    who.accounts = vec!["b/only".into()];
    let mut v = f.view();
    v.identity = Some(&who);
    let e = f.refusal("a/decider");
    assert_eq!(e.status, 400);
    assert!(e.message.contains("only decides"));
    let e = plan(
        &f.generation,
        &mut Scheduler::default(),
        &v,
        &query("a/decider"),
    )
    .err()
    .unwrap();
    assert_eq!(
        (e.status, e.message.as_str()),
        (403, "The gateway key may not use this model.")
    );
}

#[test]
fn dormant_manual_groups_do_not_partition_sessions() {
    let f = Fixture::sample(json!([
        {"id":"manual","members":["a/x","b/z"],"pick":"a/x","routing":"manual","rules":[{"use":"b/z","tokens":1}]},
        {"id":"auto","members":["a/x","b/z"],"pick":"a/x","routing":"manual","effort":"auto"},
        {"id":"outer","members":["group/auto"]}
    ]));
    let table = Affinity::default();
    let session = Session::identify(&Default::default(), b"{}", &Request::default());
    let mut v = f.view();
    v.session = Some((&session, &table));
    for name in ["manual", "auto", "outer"] {
        let p = plan(&f.generation, &mut Scheduler::default(), &v, &query(name)).unwrap();
        assert_eq!(ids(&p), ["a"]);
        assert!(p.rules.is_empty());
        assert_eq!(
            p.routing_key,
            Some(session.key("", &format!("group/{name}"))),
            "{name}"
        );
    }
}

#[test]
fn rule_override_cancels_the_kept_weight() {
    weight_override(10, "b/z");
    weight_override(10, "a/y");
}

fn weight_override(tokens: i64, previous: &str) {
    let f = Fixture::sample(
        json!([{"id":"root","routing":"weight","members":["a/x",previous],"affinity":"session","rules":[{"use":"a/x","tokens":1}]}]),
    );
    let table = Affinity::default();
    let body = br#"{"input":"hello"}"#;
    let session = Session::identify(
        &Default::default(),
        body,
        &parse(Protocol::Responses, body).unwrap(),
    );
    let owner = f.run(previous).unwrap().order.remove(0);
    table.remember(
        session.routing_key("", "group/root", true),
        &owner,
        Completion {
            turn: 1,
            now: 0,
            usage: &Usage::default(),
            stood_in: false,
        },
    );
    let mut scheduler = Scheduler::default();
    let mut v = f.view();
    v.session = Some((&session, &table));
    v.turns
        .insert(vec!["root".into()], Classification::default());
    v.facts.tokens = tokens;
    v.planning.mode = Mode::Advance;
    let p = plan(&f.generation, &mut scheduler, &v, &query("root")).unwrap();
    assert_eq!(p.order[0].row.member.id, "a/x");
    assert_eq!(p.affinity.unwrap().why, "rule");
    let next = plan(&f.generation, &mut scheduler, &f.view(), &query("root")).unwrap();
    assert_eq!(next.order[0].row.member.id, previous);
}

#[test]
#[ignore = "requires PLAN_OUT.review from the 53919f2f82 overlay"]
fn reference_53919_rule_groups() {
    let path = std::env::var("MOEPIE_PLAN_REFERENCE").unwrap();
    let body = std::fs::read_to_string(format!("{path}.review")).unwrap();
    assert_eq!(body.lines().count(), 8);
    for line in body.lines() {
        let x: Value = serde_json::from_str(line).unwrap();
        assert_eq!(
            (x["First"].as_str(), x["Next"].as_str()),
            (Some("a"), Some("a"))
        );
        weight_override(x["Tokens"].as_i64().unwrap(), "b/z");
        // Live drops rules but leaves automatic effort set in Go.
        assert_eq!(x["Ruled"], x["Auto"]);
        let effort = if x["Auto"] == true { "auto" } else { "" };
        let f = Fixture::sample(
            json!([{"id":x["ID"],"routing":"manual","pick":"a/x","members":["a/x","b/z"],"effort":effort,"rules":[{"use":"a/x","tokens":1}]}]),
        );
        let session = Session::identify(&Default::default(), b"{}", &Request::default());
        let table = Affinity::default();
        let mut v = f.view();
        v.session = Some((&session, &table));
        let name = x["ID"].as_str().unwrap();
        let p = plan(&f.generation, &mut Scheduler::default(), &v, &query(name)).unwrap();
        assert_eq!(
            p.routing_key,
            Some(session.key("", &format!("group/{name}")))
        );
    }
}
