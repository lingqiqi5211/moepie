use super::*;
use moepie_gateway::plan::plan as step;

fn need(f: &Fixture, scheduler: &mut Scheduler, v: &View<'_>, model: &str) -> Box<RuleNeed> {
    match step(&f.generation, scheduler, v, &query(model)) {
        Err(PlanError::Need(request)) => request,
        Err(PlanError::Refused(e)) => panic!("{e:?}"),
        Ok(_) => panic!("a classification was missing"),
    }
}

fn conversation(text: &str, agent: &str) -> Session {
    let mut h = axum::http::HeaderMap::new();
    h.insert("x-claude-code-session-id", "main".parse().unwrap());
    h.insert("x-claude-code-agent-id", agent.parse().unwrap());
    let body = json!({"model":"root","messages":[{"role":"user","content":text}]}).to_string();
    let req = parse(Protocol::Chat, body.as_bytes()).unwrap();
    Session::identify(&h, body.as_bytes(), &req)
}

#[test]
fn direct_target_never_asks_or_records_the_inner_rule() {
    let f = Fixture::sample(json!([
        {"id":"root","members":["group/inner","b/z"],"routing":"order","rules":[{"use":"b/z","tokens":1}]},
        {"id":"inner","members":["a/x","a/y"],"effort":"auto"}
    ]));
    let session = conversation("first", "");
    let table = Affinity::default();
    let mut scheduler = Scheduler::default();
    let mut v = f.view();
    v.session = Some((&session, &table));
    v.facts.tokens = 10;
    let root = need(&f, &mut scheduler, &v, "group~root");
    assert_eq!(root.path, ["root"]);
    assert_eq!(root.facts.tokens, 10);
    assert_eq!(root.members.len(), 3);
    v.turns.insert(
        root.path,
        Classification {
            intent: "direct".into(),
            ..Default::default()
        },
    );
    v.planning.mode = Mode::Advance;
    let p = plan(&f.generation, &mut scheduler, &v, &query("root")).unwrap();
    assert_eq!(p.order[0].row.member.model, "z");
    assert_eq!(p.rules.len(), 1);
    assert_eq!(table.previous_rule(root.key, 0).unwrap().0, "direct");
    let inner = session.rule_path_key("", "root", &["inner".into()]);
    assert!(table.previous_rule(inner, 0).is_none());
}

#[test]
fn only_the_reached_path_commits_and_returns_its_effort() {
    let f = Fixture::sample(json!([
        {"id":"first","members":["b/z","group/middle"],"routing":"order","rules":[{"use":"group/middle","tokens":1}]},
        {"id":"second","members":["group/middle"]},
        {"id":"middle","members":["group/inner"]},
        {"id":"inner","members":["a/x","a/y"],"routing":"order","effort":"auto","rules":[{"use":"a/y","tokens":1}]}
    ]));
    let session = conversation("first", "");
    let table = Affinity::default();
    let mut scheduler = Scheduler::default();
    let mut v = f.view();
    v.session = Some((&session, &table));
    v.facts.tokens = 10;
    v.facts.thinking = true;
    let root = need(&f, &mut scheduler, &v, "first");
    v.turns.insert(root.path, Classification::default());
    v.planning.mode = Mode::Advance;
    let sub = need(&f, &mut scheduler, &v, "first");
    assert_eq!(sub.path, ["first", "middle", "inner"]);
    assert_eq!(sub.group.id, "inner");
    assert_eq!(
        sub.members
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        ["a/x", "a/y"]
    );
    assert!(sub.members.iter().all(|m| m.via.is_empty()));
    assert!(table.previous_rule(root.key, 0).is_none());
    v.turns.insert(
        sub.path.clone(),
        Classification {
            intent: "edit".into(),
            effort: "high".into(),
        },
    );
    v.planning.mode = Mode::Peek;
    let p = plan(&f.generation, &mut scheduler, &v, &query("first")).unwrap();
    assert_eq!(p.rules[1].decision.effort, "high");
    assert!(table.previous_rule(root.key, 0).is_none());
    assert!(table.previous_rule(sub.key, 0).is_none());
    v.planning.mode = Mode::Advance;
    let p = plan(&f.generation, &mut scheduler, &v, &query("first")).unwrap();
    assert_eq!(p.rules[1].path, sub.path);
    assert_eq!(p.rules[1].key, Some(sub.key));
    assert_eq!(p.rules[1].decision.effort, "high");
    assert_eq!(p.order[0].row.member.model, "y");
    assert_eq!(
        table.previous_rule(sub.key, 0),
        Some(("edit".into(), "high".into(), 0))
    );
    assert!(table.previous_rule(root.key, 0).is_some());
    let other = need(&f, &mut scheduler, &v, "second");
    assert_eq!(other.path, ["second", "middle", "inner"]);
    assert_eq!(
        other.key,
        session.rule_path_key("", "second", &["middle".into(), "inner".into()])
    );
    assert!(table.previous_rule(other.key, 0).is_none());
    assert!(
        table
            .previous_rule(need(&f, &mut scheduler, &v, "inner").key, 0)
            .is_none()
    );
}

#[test]
fn an_unresolved_leader_never_consumes_rotation() {
    let f = Fixture::sample(json!([
        {"id":"root","members":["group/left","group/right"],"routing":"rotate","affinity":"off"},
        {"id":"left","members":["a/x"],"effort":"auto"},
        {"id":"right","members":["b/z"],"effort":"auto"}
    ]));
    let session = conversation("first", "");
    let table = Affinity::default();
    let mut scheduler = Scheduler::default();
    let mut v = f.view();
    v.session = Some((&session, &table));
    let first = need(&f, &mut scheduler, &v, "root");
    assert_eq!(first.path, ["root", "left"]);
    v.planning.mode = Mode::Advance;
    assert_eq!(need(&f, &mut scheduler, &v, "root").path, first.path);
    v.turns.insert(first.path, Classification::default());
    let p = plan(&f.generation, &mut scheduler, &v, &query("root")).unwrap();
    assert_eq!(ids(&p), ["a", "b"]);
    assert_eq!(
        p.routing_key,
        Some(session.routing_key("", "group/root", true))
    );
    let next = need(&f, &mut scheduler, &v, "root");
    assert_eq!(next.path, ["root", "right"]);
    assert!(table.previous_rule(next.key, 0).is_none());
}

#[test]
fn a_ruled_child_follows_the_lead_across_different_words() {
    let mut f = Fixture::sample(
        json!([{"id":"root","members":["a/x"],"affinity":"session","effort":"auto"}]),
    );
    f.readings
        .accounts
        .insert("a".into(), vec![login("one"), login("two")]);
    let table = Affinity::default();
    let mut scheduler = Scheduler::default();
    let mut run = |s: &Session, mode| {
        let mut v = f.view();
        v.session = Some((s, &table));
        v.turns
            .insert(vec!["root".into()], Classification::default());
        v.planning.mode = mode;
        plan(&f.generation, &mut scheduler, &v, &query("root")).unwrap()
    };
    let main = conversation("lead", "");
    let p = run(&main, Mode::Advance);
    assert_eq!(p.order[0].row.key, "a@one");
    assert_eq!(p.order[1].row.key, "a@two");
    assert_eq!(
        p.routing_key,
        Some(main.routing_key("", "group/root", true))
    );
    let other = conversation("different", "");
    assert_ne!(p.routing_key, run(&other, Mode::Peek).routing_key);
    table.remember(
        p.routing_key.unwrap(),
        &p.order[1],
        Completion {
            now: 0,
            turn: 1,
            usage: &Usage::default(),
            stood_in: false,
        },
    );
    assert_eq!(run(&other, Mode::Peek).order[0].row.key, "a@one");
    let child = conversation("different", "worker");
    assert_eq!(run(&child, Mode::Advance).order[0].row.key, "a@two");
    assert_eq!(run(&other, Mode::Peek).order[0].row.key, "a@one");
}

#[test]
fn a_kept_ruled_member_spends_its_own_weight_once() {
    let f = Fixture::sample(
        json!([{"id":"root","routing":"weight","members":["a/x","b/z"],"affinity":"session","effort":"auto"}]),
    );
    let table = Affinity::default();
    let mut scheduler = Scheduler::default();
    let session = conversation("leader", "");
    let key = session.routing_key("", "group/root", true);
    let owner = f.run("b/z").unwrap().order.remove(0);
    table.remember(
        key,
        &owner,
        Completion {
            now: 0,
            turn: 1,
            usage: &Usage::default(),
            stood_in: false,
        },
    );
    let mut v = f.view();
    v.session = Some((&session, &table));
    v.turns
        .insert(vec!["root".into()], Classification::default());
    let q = query("root");
    assert_eq!(
        ids(&plan(&f.generation, &mut scheduler, &v, &q).unwrap()),
        ["b", "a"]
    );
    v.planning.mode = Mode::Advance;
    assert_eq!(
        ids(&plan(&f.generation, &mut scheduler, &v, &q).unwrap()),
        ["b", "a"]
    );
    v.session = None;
    v.planning.mode = Mode::Peek;
    assert_eq!(
        ids(&plan(&f.generation, &mut scheduler, &v, &q).unwrap()),
        ["a", "b"]
    );
}

#[test]
fn resolve_uses_the_planners_aliases_and_stand_ins() {
    let f = Fixture::sample(json!([{"id":"team","members":["a/y"]}]));
    let target = resolve(&f.generation, &f.directory, &query("group~team:high")).unwrap();
    assert_eq!(target.root.unwrap().0.id, "team");
    assert_eq!(target.effort, "high");
    let number = resolve(
        &f.generation,
        &f.directory,
        &query("claude-magpie-3379780992"),
    )
    .unwrap();
    assert_eq!(number.target, "a/y");
    assert!(number.root.is_none());
    let off = Fixture::build(
        vec![provider("a", &["x"]), provider("b", &["x"])],
        json!({"noAutoGroups":true}),
        Preferences::default(),
    );
    let direct = resolve(&off.generation, &off.directory, &query("auto/x")).unwrap();
    assert_eq!(direct.target, "a/x");
    assert!(direct.root.is_none());
}
