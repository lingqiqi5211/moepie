use super::*;
use serde_json::value::to_raw_value;

#[test]
fn pin_review_stopped_uses_the_first_member_after_rules() {
    let mut a = provider("a", &["x", "y"]);
    let mut b = provider("b", &["z"]);
    for p in [&mut a, &mut b] {
        p.add_key("fixture-stop", Some("spare".into())).unwrap();
        p.keys[1].enabled = false;
    }
    a.keys[1].models = Some(vec!["y".into()]);
    let id = a.keys[1].legacy_fingerprint();
    let f = Fixture::build(
        vec![a, b],
        json!({"groups":[
            {"id":"team","routing":"order","members":["a/x","a/y","b/z"],"rules":[{"use":"b/z","tokens":1,"useEffort":"high"}]},
            {"id":"same","routing":"order","members":["a/x","a/y"],"rules":[{"use":"a/y","tokens":1}]}
        ]}),
        Preferences::default(),
    );
    let pick = |model: &str, pin: &str, tokens| {
        let mut view = f.view();
        view.facts.tokens = tokens;
        plan(
            &f.generation,
            &mut Scheduler::default(),
            &view,
            &Query {
                pin,
                ..query(model)
            },
        )
    };
    // pinOff takes the first matching member. A local exclusion cannot fall through to the next model.
    for pin in ["spare", &id] {
        assert_eq!(pick("team", pin, 0).err().unwrap().status, 400);
        let got = pick("team", pin, 1).unwrap();
        assert!(got.test_off && got.left.is_empty() && got.unlisted.is_empty());
        assert_eq!(ids(&got), ["b"]);
        assert_eq!(
            got.rule_effort(&got.order[0], &["low".into(), "high".into()]),
            "high"
        );
    }
    let scoped = format!("a/{id}");
    assert_eq!(pick("team", &scoped, 1).err().unwrap().status, 400);
    let got = pick("same", &scoped, 1).unwrap();
    assert_eq!(got.order.len(), 1);
    assert_eq!(got.order[0].row.member.model, "y");
}

#[test]
fn pin_review_mixed_plan_omits_the_key_not_returned_by_keys_for() {
    let mut p = ProviderSettings::from_preset("volcengine", None).unwrap();
    p.models = vec!["api-only".into()];
    p.add_key("coding", Some("plan-only".into())).unwrap();
    let id = p.add_key("metered", Some("payg".into())).unwrap();
    p.set_key_plan(&id, Some("api")).unwrap();
    let fp = p.keys[0].legacy_fingerprint();
    let f = Fixture::build(vec![p], json!({}), Preferences::default());
    for pin in [&fp, &format!("volcengine/{fp}")] {
        let q = Query {
            pin,
            ..query("volcengine/api-only")
        };
        let e = plan(&f.generation, &mut Scheduler::default(), &f.view(), &q)
            .err()
            .unwrap();
        assert_eq!(e.status, 404);
        assert!(e.message.contains("payg") && !e.message.contains("plan-only"));
    }
}

#[test]
fn pin_review_all_plans_miss_and_only_the_named_key_returns() {
    let mut p = ProviderSettings::from_preset("volcengine", None).unwrap();
    p.models = vec!["fixture-new-model".into()];
    p.add_key("coding", None).unwrap();
    let id = p.add_key("agent", None).unwrap();
    p.set_key_plan(&id, Some("agent")).unwrap();
    let pin = format!("volcengine/{}", p.keys[1].legacy_fingerprint());
    let f = Fixture::build(vec![p], json!({}), Preferences::default());
    let plans = &f
        .generation
        .catalog
        .listing("volcengine")
        .unwrap()
        .plan_models;
    assert_eq!(plans.len(), 2);
    assert!(
        plans
            .values()
            .all(|ms| !ms.iter().any(|m| m == "fixture-new-model"))
    );
    let model = "volcengine/fixture-new-model";
    assert_eq!(f.run(model).unwrap().order.len(), 2);
    let q = Query {
        pin: &pin,
        ..query(model)
    };
    let got = plan(&f.generation, &mut Scheduler::default(), &f.view(), &q).unwrap();
    assert_eq!(got.order.len(), 1);
    assert_eq!(got.order[0].row.key, format!("volcengine#{id}"));
}

#[test]
fn pin_wire_matches_the_63_go_login_cases() {
    // bd86391015fb pinnedName + pinTargets + pinnedBy. Each host has one
    // login. A slash in a bare ID is interpreted as a provider separator.
    let mut f = Fixture::build(
        vec![provider("a", &["m"])],
        json!({}),
        Preferences::default(),
    );
    for (id, raw, upper, lower) in [
        ("owner", "owner", "OWNER", "owner"),
        ("a.bc-47", "a.bc-47", "A.BC-47", "a.bc-47"),
        ("Étage", "%C3%89tage", "%C3%89TAGE", "%C3%A9tage"),
        ("Ä", "%C3%84", "%C3%84", "%C3%A4"),
        (
            "北冥",
            "%E5%8C%97%E5%86%A5",
            "%E5%8C%97%E5%86%A5",
            "%E5%8C%97%E5%86%A5",
        ),
        ("Σigma", "%CE%A3igma", "%CE%A3IGMA", "%CF%83igma"),
        ("a+b", "a+b", "A+B", "a+b"),
        ("foo/bar", "foo%2Fbar", "FOO%2FBAR", "foo%2Fbar"),
        ("a%2Fb", "a%252Fb", "A%252FB", "a%252fb"),
    ] {
        f.readings.accounts.insert("a".into(), vec![login(id)]);
        let bare = id != "foo/bar";
        for (pin, hit) in [
            (raw, bare),
            (upper, bare),
            (lower, bare),
            (&format!("a%2F{raw}"), true),
            (&format!("A%2F{lower}"), true),
            (&format!("b%2F{raw}"), false),
            ("missing", false),
        ] {
            let q = Query {
                pin,
                ..query("a/m")
            };
            let result = plan(&f.generation, &mut Scheduler::default(), &f.view(), &q);
            if hit {
                let p = result.unwrap();
                assert_eq!(p.order.len(), 1, "{id}: {pin}");
                assert_eq!(p.order[0].row.key, format!("a@{}", id.to_lowercase()));
            } else {
                assert_eq!(result.err().unwrap().status, 404, "{id}: {pin}");
            }
        }
    }
}

#[test]
fn pin_provider_case_never_falls_through_to_a_login_or_label() {
    let mut other = provider("other", &["m"]);
    other.keys[0].label = Some("Aa/target".into());
    let mut f = Fixture::build(
        vec![provider("Aa", &["m"]), provider("aA", &["m"]), other],
        json!({}),
        Preferences::default(),
    );
    let mut named = login("first");
    named.user = "Aa/target".into();
    let mut alias = login("third");
    alias.user = "Aa@target".into();
    let mut mail = login("mail");
    mail.user = "someone@example.test".into();
    let mut slash = login("second");
    slash.user = "org/user".into();
    f.readings.accounts.insert(
        "Aa".into(),
        vec![named, alias, mail, slash, login("target")],
    );
    let select = |model: &str, pin: &str, who: Option<&Identity>| {
        let mut v = f.view();
        v.identity = who;
        let q = Query {
            pin,
            ..query(model)
        };
        plan(&f.generation, &mut Scheduler::default(), &v, &q)
            .map(|p| p.order.into_iter().map(|c| c.row.key).collect::<Vec<_>>())
    };
    assert_eq!(select("Aa/m", "Aa/target", None).unwrap(), ["Aa@target"]);
    assert_eq!(select("Aa/m", "Aa%40target", None).unwrap(), ["Aa@target"]);
    assert_eq!(select("Aa/m", "org/user", None).unwrap(), ["Aa@second"]);
    assert_eq!(
        select("Aa/m", "someone@example.test", None).unwrap(),
        ["Aa@mail"]
    );
    for (model, pin) in [
        ("Aa/m", "AA/target"),
        ("Aa/m", "aA/target"),
        ("other/m", "Aa/target"),
    ] {
        assert_eq!(select(model, pin, None).unwrap_err().status, 404);
    }
    let mut who = identity();
    who.accounts = vec!["Aa/third".into()];
    assert_eq!(
        select("Aa/m", "Aa@target", Some(&who)).unwrap_err().status,
        404
    );
    who.accounts = vec!["Aa/first".into()];
    let hidden = select("Aa/m", "Aa/target", Some(&who)).unwrap_err();
    let missing = select("Aa/m", "Aa/missing", Some(&who)).unwrap_err();
    assert_eq!((hidden.status, missing.status), (404, 404));
    assert_eq!(hidden.message, missing.message);
    assert!(!hidden.message.contains("target"));
}

fn fallback() -> ProviderSettings {
    let mut a = provider("a", &["x"]);
    a.routing
        .insert("fallback".into(), to_raw_value(&["b/y"]).unwrap());
    a
}

#[test]
fn count_free_changes_both_price_and_free_routing() {
    struct Paid;
    impl PriceLookup for Paid {
        fn price(&self, id: &str, _: &str, _: Timestamp) -> Option<Price> {
            let mut price = Price::default();
            price.base.input = if id == "a" { 1. } else { 9. };
            Some(price)
        }
    }
    for strategy in ["free", "cheap"] {
        for flag in [false, true] {
            let mut b = provider("b", &["z"]);
            b.billing.insert(
                "countFree".into(),
                serde_json::value::to_raw_value(&flag).unwrap(),
            );
            let f = Fixture::build(
                vec![provider("a", &["y"]), b],
                json!({"groups":[{"id":"test","routing":strategy,"members":["a/y","b/z"]}]}),
                Preferences::default(),
            );
            let mut view = f.view();
            view.planning.prices = Some(&Paid);
            let p = plan(
                &f.generation,
                &mut Scheduler::default(),
                &view,
                &query("group/test"),
            )
            .unwrap();
            assert_eq!(
                ids(&p),
                if flag { ["b", "a"] } else { ["a", "b"] },
                "{strategy} {flag}"
            );
        }
    }
}
#[test]
fn direct_policy_and_fallback_flags_are_per_provider() {
    for (default, sink, no_sink, expected) in [
        (false, false, false, false),
        (true, false, false, true),
        (true, false, true, false),
        (false, true, false, true),
    ] {
        let mut a = fallback();
        a.routing
            .insert("sink".into(), to_raw_value(&sink).unwrap());
        a.routing
            .insert("noSink".into(), to_raw_value(&no_sink).unwrap());
        let mut f = Fixture::build(
            vec![a, provider("b", &["y"])],
            json!({}),
            Preferences::default(),
        );
        f.defaults.sink = default;
        let p = f.run("a/x").unwrap();
        assert_eq!(ids(&p), ["a", "b"]);
        assert!(!p.order[0].fallback);
        assert!(p.order[1].fallback);
        assert_eq!(p.order[0].policy.sink, expected);
        assert_eq!(p.order[1].policy.sink, default);
    }
}

#[test]
fn restricted_fallback_cannot_hide_the_primary_bar() {
    let mut a = fallback();
    a.keys[0].models = Some(vec!["other".into()]);
    let f = Fixture::build(
        vec![a, provider("b", &["y"])],
        json!({}),
        Preferences::default(),
    );
    let mut who = identity();
    who.models = vec!["a/x".into()];
    let mut view = f.view();
    view.identity = Some(&who);
    let e = plan(
        &f.generation,
        &mut Scheduler::default(),
        &view,
        &query("a/x"),
    )
    .err()
    .unwrap();
    assert_eq!(e.status, 403);
    assert!(
        e.message
            .starts_with("model \"a/x\" is set not to be served by any account or key of a:"),
        "{}",
        e.message
    );
    assert_eq!(e.left.len(), 1);
    assert_eq!(e.left[0].detail, "barred");
}

#[test]
fn named_group_with_no_permitted_account_returns_an_account_denial() {
    let f = Fixture::sample(json!([{"id":"team","members":["a/x"]}]));
    let mut who = identity();
    who.models = vec!["group/team".into()];
    who.accounts = vec!["a/other".into()];
    let mut v = f.view();
    v.identity = Some(&who);
    let err = plan(&f.generation, &mut Scheduler::default(), &v, &query("team"))
        .err()
        .unwrap();
    assert_eq!(err.status, 403);
    assert_eq!(
        err.message,
        "The gateway key is not allowed to use any account or key behind this model."
    );
    assert!(err.left.is_empty());
}

#[test]
fn inactive_logins_neither_match_a_pin_nor_appear_as_choices() {
    let mut f = Fixture::sample(json!([]));
    f.readings.accounts.insert(
        "a".into(),
        vec![
            Account {
                disabled: true,
                ..login("off")
            },
            Account {
                expires_ms: Some(0),
                ..login("old")
            },
            login("ok"),
        ],
    );
    for pin in ["label-off", "label-old", "missing", "a@old"] {
        let mut q = query("a/y");
        q.pin = pin;
        let e = plan(&f.generation, &mut Scheduler::default(), &f.view(), &q)
            .err()
            .unwrap();
        assert_eq!(e.status, 404);
        assert_eq!(
            e.message,
            format!(
                "X-Magpie-Account: no account {pin:?} serves this model; its accounts are label-ok"
            )
        );
    }
}

#[test]
fn unread_only_holds_an_effective_limit() {
    let mut f = Fixture::sample(json!([]));
    f.readings.accounts.insert("a".into(), vec![login("owner")]);
    for (percent, week, credits, held) in [
        (0, 0, false, false),
        (100, 0, false, false),
        (0, 100, false, false),
        (0, 99, false, true),
        (1, 0, false, true),
        (0, 0, true, true),
        (80, 100, false, true),
    ] {
        f.readings.caps.insert(
            "a@owner".into(),
            Cap {
                percent,
                windows: [("week".into(), week)].into(),
                no_credits: credits,
                unread: "its usage hasn't been read yet".into(),
            },
        );
        if held {
            let e = f.refusal("a/x");
            assert_eq!((e.status, e.retry_after), (429, None));
            assert_eq!(
                e.left[0].detail,
                if credits {
                    "credits unread"
                } else {
                    "usage unread"
                }
            );
        } else {
            assert_eq!(f.run("a/x").unwrap().order[0].row.key, "a@owner");
        }
    }
}

#[test]
fn aliases_preserve_effort_and_desktop_numbers() {
    let f = Fixture::sample(json!([{"id":"team","members":["a/y"]}]));
    for name in [
        "anthropic/magpie-3379780992",
        "mythos-magpie-3379780992",
        "claude-magpie-3379780992",
        "magpie-3379780992.anthropic.claude",
    ] {
        assert_eq!(f.run(name).unwrap().scope, "a/y");
    }
    for (name, scope, effort) in [
        ("a~y:high", "a/y", "high"),
        ("group~team:high", "group/team", "high"),
        ("a~y:off", "a/y", "none"),
    ] {
        let p = f.run(name).unwrap();
        assert_eq!((p.scope.as_str(), p.asked_effort.as_str()), (scope, effort));
    }
}

fn disabled_fixture(groups: Value) -> Fixture {
    Fixture::build(
        vec![provider("a", &["y"]), provider("b", &["z"])],
        json!({"groups":groups}),
        Preferences {
            disabled_models: vec!["a/y".into()],
            ..Default::default()
        },
    )
}

#[test]
fn disabled_members_are_explained_through_patterns_and_nested_groups() {
    let f = disabled_fixture(json!([
        {"id":"inner","name":"Inner","members":["a/y"]},
        {"id":"outer","name":"Outer","members":["group/inner"]},
        {"id":"match","name":"Match","match":["a/*"]},
        {"id":"mixed","members":["group/inner","b/z"]},
        {"id":"empty","match":["absent/*"]},
        {"id":"cycle","members":["group/cycle"]}
    ]));
    assert_eq!(ids(&f.run("mixed").unwrap()), ["b"]);
    assert_eq!(f.refusal("empty").status, 404);
    assert_eq!(f.refusal("cycle").status, 404);
    for group in ["inner", "outer", "match"] {
        let e = f.refusal(&format!("group/{group}"));
        assert_eq!(e.status, 403, "{}", e.message);
        assert!(e.message.contains("is (a/y)"));
    }
}

#[test]
fn disabled_manual_model_by_bare_name() {
    let e = disabled_fixture(json!([])).refusal("y");
    assert_eq!(e.status, 403);
    assert!(e.message.contains("matches \"a/y\""));
}

#[test]
fn disabled_login_models_require_a_current_login() {
    let mut a = provider("a", &["x"]);
    a.account_only = true;
    a.keys.clear();
    let mut f = Fixture::with_accounts(
        vec![a],
        json!({"groups":[{"id":"team","match":["a/*"]}]}),
        Preferences {
            disabled_models: vec!["a/x".into()],
            ..Default::default()
        },
        &["a"],
    );
    for (disabled, expires_ms, status) in [
        (true, None, 404),
        (false, Some(0), 404),
        (false, Some(1), 403),
    ] {
        f.readings.accounts.insert(
            "a".into(),
            vec![Account {
                disabled,
                expires_ms,
                ..login("owner")
            }],
        );
        for m in ["X", "group/team"] {
            let e = f.refusal(m);
            assert_eq!(e.status, status, "{}", e.message);
            assert_eq!(e.message.contains("a/x"), status == 403);
        }
    }
}

#[test]
fn credit_limit_does_not_opt_into_an_implicit_group() {
    let mut f = Fixture::sample(json!([{"id":"team","members":["a/y","b/z"]}]));
    f.readings.accounts.insert("a".into(), vec![login("owner")]);
    f.readings.allowances.insert(
        "a@owner".into(),
        Allowance {
            limits: vec![Limit {
                used: 100.,
                ..Default::default()
            }],
            ..Default::default()
        },
    );
    f.readings.caps.insert(
        "a@owner".into(),
        Cap {
            no_credits: true,
            ..Default::default()
        },
    );
    let e = f.refusal("a/y");
    assert_eq!(e.status, 429);
    assert!(e.message.starts_with("usage limit reached"));
    f.readings.caps.get_mut("a@owner").unwrap().percent = 80;
    assert_eq!(ids(&f.run("a/y").unwrap()), ["b"]);
}

#[test]
fn hidden_models_resolve_without_appearing_in_suggestions() {
    let mut a = provider("a", &["claude-opus-4.6"]);
    a.discovery
        .insert("unlisted".into(), to_raw_value(&true).unwrap());
    let f = Fixture::build(vec![a], json!({}), Preferences::default());
    for m in ["a~claude-opus-4.6", "a/claude-opus-4-6"] {
        assert_eq!(f.run(m).unwrap().scope, "a/claude-opus-4.6");
    }
    assert!(
        !f.refusal("claude-typo")
            .message
            .contains("a/claude-opus-4.6")
    );
}

#[test]
fn desktop_keeps_a_subscription_unlisted_by_a_group() {
    let config = json!({"groups":[{"id":"quiet","members":["a/y"],"unlists":true}]});
    let name = "anthropic/magpie-3379780992";
    let mut a = provider("a", &["y"]);
    let key = Fixture::build(vec![a.clone()], config.clone(), Preferences::default());
    assert_eq!(key.refusal(name).status, 404);
    assert_eq!(key.run("a~y").unwrap().scope, "a/y");
    a.account_only = true;
    a.keys.clear();
    let mut f = Fixture::with_accounts(vec![a], config, Preferences::default(), &["a"]);
    f.readings.accounts.insert("a".into(), vec![login("owner")]);
    assert_eq!(f.run(name).unwrap().order[0].row.key, "a@owner");
}

#[test]
fn off_provider_by_bare_name() {
    let mut p = provider("off", &["solo"]);
    p.enabled = false;
    let f = Fixture::build(vec![p], json!({}), Preferences::default());
    let e = f.refusal("off/solo");
    assert!(e.message.starts_with("off is switched off in Magpie"));
    let e = f.refusal("solo");
    assert_eq!(e.status, 404);
    assert!(e.message.starts_with("off is switched off in Magpie"));
    assert!(
        f.refusal("unrelated")
            .message
            .starts_with("magpie knows no model")
    );
}

#[test]
fn unread_at_renewal_is_still_held_but_can_fall_back() {
    for (primary, asked) in [(provider("a", &["x"]), "group/team"), (fallback(), "a/x")] {
        let mut f = Fixture::build(
            vec![primary, provider("b", &["y"])],
            json!({"groups":[{"id":"team","members":["a/x","b/y"]}]}),
            Preferences::default(),
        );
        for unread in [false, true] {
            f.readings.budgets.insert(
                "a".into(),
                Budget {
                    limit: 5.,
                    spent: 5.,
                    unread,
                    renew_ms: Some(if unread { 0 } else { 5000 }),
                    ..Default::default()
                },
            );
            let plan = f.run(asked).unwrap();
            assert_eq!(ids(&plan), ["b"]);
            assert_eq!(plan.left[0].reason, Skip::Capped);
            assert_eq!(
                plan.left[0].until_ms,
                Some(if unread { 60000 } else { 5000 })
            );
        }
    }
}

#[test]
fn then_does_not_suppress_the_inner_rule() {
    let mut f = Fixture::sample(json!([
        {"id":"root","members":["group/inner","b/z"],"routing":"order","rules":[{"use":"b/z","tokens":1},{"use":"a/x","tokens":1}]},
        {"id":"inner","members":["a/x","a/y"],"routing":"order","rules":[{"use":"a/y","tokens":1}]}
    ]));
    f.cool("b", 300);
    let mut view = f.view();
    view.facts.tokens = 1;
    let p = plan(
        &f.generation,
        &mut Scheduler::default(),
        &view,
        &query("root"),
    )
    .unwrap();
    assert_eq!(p.rules[0].decision.hit.then, ["a/x"]);
    assert_eq!(p.order[0].row.member.model, "y");
    assert_eq!(p.rules[1].path, ["root", "inner"]);
}

#[test]
fn shared_fallback_effort_follows_the_primary_path() {
    let mut f = Fixture::sample(json!([
        {"id":"root","members":["a/x","group/inner"],"routing":"order"},
        {"id":"inner","members":["b/z","a/x"],"routing":"order","rules":[{"use":"b/z","useEffort":"high","tokens":1}]}
    ]));
    f.cool("a", 300);
    let mut view = f.view();
    view.facts.tokens = 1;
    let p = plan(
        &f.generation,
        &mut Scheduler::default(),
        &view,
        &query("root"),
    )
    .unwrap();
    assert_eq!(ids(&p), ["b", "a"]);
    assert_eq!(p.rules[0].decision.hit.use_effort, "high");
    let levels = ["low".into(), "high".into()];
    assert_eq!(p.rule_effort(&p.order[0], &levels), "high");
    assert_eq!(p.order[1].row.member.also[0].via[0].id, "inner");
    assert_eq!(p.rule_effort(&p.order[1], &levels), "");
}

#[test]
fn key_protocol_falls_back_only_when_the_pool_has_no_endpoint() {
    let mut p = provider("a", &["x"]);
    p.keys[0].protocol = Some(Protocol::Messages);
    let f = Fixture::build(vec![p.clone()], json!({}), Preferences::default());
    let got = f.run("a/x").unwrap();
    assert_eq!(got.order[0].row.key, f.key("a"));
    assert!(matches!(&got.order[0].credential,Credential::Key(k) if k.protocol.is_none()));
    let other = p.add_key("second", None).unwrap();
    let f = Fixture::build(vec![p.clone()], json!({}), Preferences::default());
    let got = f.run("a/x").unwrap();
    assert_eq!(got.order.len(), 1);
    assert_eq!(got.order[0].row.key, format!("a#{other}"));
    let mut q = query("a/x");
    let absent = f.key("a");
    q.pin = &absent;
    let e = plan(&f.generation, &mut Scheduler::default(), &f.view(), &q)
        .err()
        .unwrap();
    assert_eq!(e.status, 404);
    p.keys[1].models = Some(vec!["other".into()]);
    let f = Fixture::build(vec![p], json!({}), Preferences::default());
    assert_eq!(f.refusal("a/x").status, 403);
}

#[test]
fn protocol_pools_and_plan_lists_are_built_from_the_keys() {
    let mut a = provider("a", &["x"]);
    a.endpoints.anthropic.clone_from(&a.endpoints.chat);
    a.add_key("second", None).unwrap();
    a.keys[0].protocol = Some(Protocol::Chat);
    a.keys[1].protocol = Some(Protocol::Messages);
    let f = Fixture::build(vec![a], json!({}), Preferences::default());
    let mut q = query("a/x");
    q.protocol = Protocol::Messages;
    let p = plan(&f.generation, &mut Scheduler::default(), &f.view(), &q).unwrap();
    assert_eq!(p.order.len(), 2);
    assert!(
        matches!(&p.order[0].credential,Credential::Key(k) if k.protocol==Some(Protocol::Messages))
    );
    assert!(p.order[1].row.aside);
    let mut p = ProviderSettings::from_preset("volcengine", None).unwrap();
    p.models = vec!["api-only".into()];
    p.add_key("coding", None).unwrap();
    let id = p.add_key("metered", None).unwrap();
    p.set_key_plan(&id, Some("api")).unwrap();
    let f = Fixture::build(vec![p], json!({}), Preferences::default());
    let got = f.run("volcengine/api-only").unwrap();
    assert_eq!(got.order[0].row.key, format!("volcengine#{id}"));
    assert_eq!(got.left[0].reason, Skip::Planless);
    let mut q = query("volcengine/api-only");
    q.pin = &got.left[0].key;
    let e = plan(&f.generation, &mut Scheduler::default(), &f.view(), &q)
        .err()
        .unwrap();
    assert_eq!(e.status, 404);
}
