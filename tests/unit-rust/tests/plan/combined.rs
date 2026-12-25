use super::*;
use serde_json::value::to_raw_value;

fn spent() -> Budget {
    Budget {
        limit: 5.,
        spent: 5.,
        renew_ms: Some(60_000),
        ..Default::default()
    }
}

fn partial_pause(restricted: bool) -> NoRoute {
    let mut b = provider("b", &["y"]);
    b.account_only = true;
    b.keys.clear();
    let mut f = Fixture::with_accounts(
        vec![provider("a", &["x"]), b],
        json!({"groups":[{"id":"team","members":["a/x","b/y"],"rules":[{"use":"a/x","agents":["cli"],"pause":true}]}]}),
        Preferences::default(),
        &["b"],
    );
    let mut who = identity();
    who.models = vec!["group/team".into()];
    who.accounts = vec!["b/other".into()];
    let accounts = if restricted {
        vec![login("owner")]
    } else {
        vec![]
    };
    f.readings.accounts.insert("b".into(), accounts);
    let mut view = f.view();
    view.identity = restricted.then_some(&who);
    view.facts.agent = "cli".into();
    plan(
        &f.generation,
        &mut Scheduler::default(),
        &view,
        &query("team"),
    )
    .err()
    .unwrap()
}

#[test]
fn paused_and_denied() {
    let e = partial_pause(true);
    assert_eq!(e.status, 403, "{}", e.message);
    assert_eq!(
        e.message,
        "The gateway key is not allowed to use any account or key behind this model."
    );
    assert_eq!(e.left.len(), 1);
    assert_eq!(
        (e.left[0].provider.as_str(), e.left[0].reason),
        ("a", Skip::Paused)
    );
}

#[test]
fn paused_and_signed_out() {
    let e = partial_pause(false);
    assert_eq!(e.status, 404, "{}", e.message);
    assert_eq!(e.message, "none of team's models is ready");
}

#[test]
fn strict_budget_keeps_the_owner() {
    let mut f = Fixture::sample(json!([{"id":"team","members":["a/y","b/z"],"affinity":"strict"}]));
    let owner = f.run("a/y").unwrap().order.remove(0);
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
    f.readings.budgets.insert("a".into(), spent());
    f.readings.budgets.insert(
        "b".into(),
        Budget {
            renew_ms: Some(3000),
            ..spent()
        },
    );
    for other_spent in [false, true] {
        f.readings.budgets.get_mut("b").unwrap().spent = if other_spent { 5. } else { 0. };
        let mut v = f.view();
        v.session = Some((&session, &table));
        let e = plan(&f.generation, &mut Scheduler::default(), &v, &query("team"))
            .err()
            .expect("strict must not switch to b");
        assert_eq!((e.status, e.retry_after), (429, Some(61)));
        assert!(e.message.starts_with("budget reached:"));
        assert_eq!(e.left.len(), 1);
        assert_eq!(e.left[0].provider, "a");
    }
    f.readings.budgets.get_mut("a").unwrap().unread = true;
    f.readings.budgets.remove("b");
    let mut v = f.view();
    v.session = Some((&session, &table));
    let e = plan(&f.generation, &mut Scheduler::default(), &v, &query("team"))
        .err()
        .expect("unread budget must keep the same strict owner");
    assert_eq!((e.status, e.retry_after), (429, Some(61)));
    assert_eq!(e.left[0].detail, "budget unread");
}

#[test]
fn strict_budget_covers_a_later_authorized_key() {
    let mut a = provider("a", &["x"]);
    a.add_key("second", None).unwrap();
    let mut f = Fixture::build(
        vec![a, provider("b", &["z"])],
        json!({"groups":[{"id":"team","members":["a/x","b/z"],"affinity":"strict"}]}),
        Preferences::default(),
    );
    let owner = f.run("a/x").unwrap().order.remove(1);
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
    f.readings.budgets.insert("a".into(), spent());
    let mut v = f.view();
    v.session = Some((&session, &table));
    let e = plan(&f.generation, &mut Scheduler::default(), &v, &query("team"))
        .err()
        .expect("strict must not leave the second key");
    assert_eq!((e.status, e.retry_after), (429, Some(61)));
    assert_eq!(e.left.len(), 1);
    assert_eq!(e.left[0].key, owner.row.key);
}

#[test]
fn login_does_not_read_api_spend() {
    let mut a = provider("a", &["x"]);
    a.account_only = true;
    a.keys.clear();
    let mut f = Fixture::with_accounts(vec![a], json!({}), Preferences::default(), &["a"]);
    f.readings.accounts.insert("a".into(), vec![login("owner")]);
    f.readings.budgets.insert("a".into(), spent());
    assert_eq!(f.run("a/x").unwrap().order[0].row.key, "a@owner");
}

#[test]
fn hidden_fallback_cannot_block_authorized_group() {
    let mut a = provider("a", &["x"]);
    a.routing
        .insert("fallback".into(), to_raw_value(&["b/y"]).unwrap());
    let mut f = Fixture::build(
        vec![a, provider("b", &["y"]), provider("c", &["w"])],
        json!({"groups":[{"id":"team","members":["a/x","c/w"]}]}),
        Preferences::default(),
    );
    f.readings.accounts.insert("a".into(), vec![login("owner")]);
    f.readings.caps.insert(
        "a@owner".into(),
        Cap {
            percent: 85,
            unread: "unread".into(),
            ..Default::default()
        },
    );
    let mut who = identity();
    who.models = vec!["a/x".into(), "c/w".into()];
    let mut view = f.view();
    view.identity = Some(&who);
    let p = plan(
        &f.generation,
        &mut Scheduler::default(),
        &view,
        &query("a/x"),
    )
    .unwrap();
    assert_eq!(ids(&p), ["c"]);
    assert_eq!(p.left.len(), 1);
    assert_eq!(p.left[0].key, "a@owner");
}

#[test]
fn endpoint_recovery_never_overrides_a_key_model_list() {
    let mut a = provider("a", &["x"]);
    a.keys[0].protocol = Some(Protocol::Messages);
    a.keys[0].models = Some(vec!["other".into()]);
    let f = Fixture::build(vec![a.clone()], json!({}), Preferences::default());
    let e = f.refusal("a/x");
    assert_eq!(e.status, 403);
    assert_eq!(e.left[0].detail, "barred");
    let id = a.add_key("second", None).unwrap();
    let f = Fixture::build(vec![a], json!({}), Preferences::default());
    let p = f.run("a/x").unwrap();
    assert_eq!(p.order.len(), 1);
    assert_eq!(p.order[0].row.key, format!("a#{id}"));
    assert_eq!(p.left[0].detail, "barred");
}

#[test]
fn hidden_login_and_desktop_are_absent_from_public_catalog() {
    for hidden in [false, true] {
        let mut a = provider("a", &["gpt-5", "x"]);
        a.account_only = true;
        a.keys.clear();
        a.discovery
            .insert("unlisted".into(), to_raw_value(&hidden).unwrap());
        let mut f = Fixture::with_accounts(vec![a], json!({}), Preferences::default(), &["a"]);
        f.readings.accounts.insert("a".into(), vec![login("owner")]);
        let e = f.refusal("gpt-5-typo");
        assert_eq!(e.status, 404);
        assert_eq!(e.message.contains("a/gpt-5"), !hidden, "{}", e.message);
        let name = "anthropic/magpie-2891409203";
        if hidden {
            assert_eq!(f.refusal(name).status, 404);
        } else {
            assert_eq!(f.run(name).unwrap().scope, "a/x");
        }
    }
}
