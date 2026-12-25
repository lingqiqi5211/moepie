use super::*;
use moepie_gateway::{
    affinity::{Affinity, Decision, Policy, Strict, stands_in},
    session::SessionKey,
};
use moepie_protocol::ir::Usage;

fn key() -> SessionKey {
    session("thread").key("one", "p")
}
fn choose(
    t: &Affinity,
    cs: &[Candidate],
    (mode, routing): (&str, &str),
    within: bool,
    now: i64,
) -> Decision {
    t.decide(
        key(),
        Policy {
            turn: Turn { number: 1, within },
            mode,
            routing,
            ..Default::default()
        },
        cs,
        (now, Mode::Advance),
    )
}
fn tokens(n: u64) -> Usage {
    Usage {
        input: Some(n),
        ..Default::default()
    }
}

#[test]
fn cold_boundaries_and_silent_usage() {
    let t = Affinity::default();
    let mut cs = [route("a"), route("b")];
    for (host, agent, cold) in [
        ("api.deepseek.com.invalid", "", 300000),
        ("notapi.deepseek.com", "", 300000),
        ("api.deepseek.com", "", 3600000),
        ("relay.invalid", "codex", 3600000),
        ("relay.invalid", "other", 300000),
    ] {
        Arc::make_mut(&mut cs[1].provider).endpoints.chat = Some(format!("https://{host}"));
        if !agent.is_empty() {
            cs[1].credential = account(agent);
        }
        t.remember(key(), &cs[1], completion(1, &tokens(1023), false, 0));
        assert_eq!(choose(&t, &cs, ("", ""), false, 1).why, "no-cache");
        t.remember(key(), &cs[1], completion(1, &tokens(1024), false, 0));
        for now in [i64::MIN, -1, 0, cold] {
            assert_eq!(choose(&t, &cs, ("", ""), false, now).kept, Some(1));
        }
        assert_eq!(choose(&t, &cs, ("", ""), false, cold + 1).why, "cold");
    }
    let u = Usage {
        input: Some(3000),
        cache_read: Some(100),
        ..Default::default()
    };
    t.remember(key(), &cs[1], completion(1, &u, false, 0));
    assert_eq!(choose(&t, &cs, ("", ""), false, 0).why, "no-cache");
}

#[test]
fn hour_cache_refreshes_only_for_full_reads() {
    let t = Affinity::default();
    let cs = [route("a"), route("b")];
    let read = |n| Usage {
        cache_read: Some(n),
        ..Default::default()
    };
    let write = Usage {
        cache_write: Some(1200),
        cache_write_1h: Some(1200),
        ..read(60)
    };
    t.remember(key(), &cs[1], completion(1, &write, false, 0));
    assert_eq!(choose(&t, &cs, ("", ""), false, 3600000).why, "cache");
    t.remember(key(), &cs[1], completion(2, &read(1260), false, 3600000));
    assert_eq!(choose(&t, &cs, ("", ""), false, 7200000).why, "cache");
    t.remember(key(), &cs[1], completion(3, &read(1259), false, 7200000));
    assert_eq!(choose(&t, &cs, ("", ""), false, 7500001).why, "cold");
    t.remember(key(), &cs[1], completion(4, &write, false, 8000000));
    t.remember(key(), &cs[0], completion(5, &read(2000), false, 8100000));
    assert_eq!(choose(&t, &cs, ("", ""), false, 8500000).why, "cold");
}

#[test]
fn main_only_at_turn_boundary_and_interruptions() {
    let t = Affinity::default();
    let mut cs = vec![route("a"), route("b")];
    cs[1].fallback = true;
    t.remember(key(), &cs[1], completion(1, &tokens(3000), false, 0));
    for routing in ["", "order", "rotate", "usage", "weight"] {
        for mode in ["", "session", "turn"] {
            assert_eq!(choose(&t, &cs, (mode, routing), false, 9).why, "main");
            assert_eq!(choose(&t, &cs, (mode, routing), true, 9).kept, Some(1));
        }
    }
    let strict = choose(&t, &cs, ("strict", ""), false, 9);
    assert_eq!(strict.main, Some(0));
    strict.interrupted(&t, key(), &cs[1], false);
    let d = choose(&t, &cs, ("", ""), true, 10);
    assert_eq!(d.why, "turn");
    d.interrupted(&t, key(), &cs[1], true);
    d.interrupted(&t, key(), &cs[0], false);
    assert!(t.get(key(), 10).is_some());
    d.interrupted(&t, key(), &cs[1], false);
    assert!(t.get(key(), 10).is_none());
}

#[test]
fn strict_owner_and_remote_vendor() {
    let t = Affinity::default();
    let mut owner = route("b");
    Arc::make_mut(&mut owner.provider).preset = Some("remote-magpie".into());
    owner.row.member.model = "up/m".into();
    owner.row.member.effort = "high".into();
    let mut sibling = owner.clone();
    sibling.row.member.model = "up/n".into();
    let mut other = owner.clone();
    other.row.member.model = "foreign/m".into();
    let mut lower = owner.clone();
    lower.row.member.effort = "low".into();
    let mut cs = vec![
        route("a"),
        other.clone(),
        sibling.clone(),
        lower,
        owner.clone(),
    ];
    t.remember(key(), &owner, completion(1, &tokens(0), false, 0));
    let answer = t.get(key(), 9).unwrap();
    assert_eq!(
        answer.strict(&cs[..2], &cs[2..], &[]),
        Strict::Restore(vec![0, 1, 2])
    );
    assert_eq!(answer.strict(&cs[..2], &[], &cs), Strict::Held(2));
    assert_eq!(answer.strict(&cs, &[], &cs), Strict::Ordinary);
    assert_eq!(choose(&t, &cs[..2], ("strict", ""), false, 9).why, "gone");
    let d = choose(&t, &cs, ("strict", ""), false, 9);
    assert_eq!(d.kept, Some(4));
    d.apply(&mut Scheduler::default(), &mut cs);
    assert_eq!(cs.len(), 3);
    assert!(cs.iter().all(|c| answer.same_vendor(c) && !c.row.turn));
    assert_eq!(cs[0].row.member.effort, "high");
    t.forget(key(), &other);
    assert!(t.get(key(), 9).is_some());
    assert_eq!(choose(&t, &cs[1..], ("strict", ""), false, 9).kept, Some(1));
}

#[test]
fn availability_precedes_retention() {
    use moepie_core::outage::{Options, Reply, Target, classify};
    let t = Affinity::default();
    let mut cs = [route("a"), route("b")];
    t.remember(key(), &cs[1], completion(1, &tokens(4096), false, 0));
    let why = |cs: &[Candidate], within| choose(&t, cs, ("session", ""), within, 1).why;
    cs[1].row.reserve = 1;
    assert_eq!(why(&cs, true), "reserve");
    cs[1].row.reserve = 0;
    cs[1].row.credits_last = true;
    assert_eq!(why(&cs, true), "credits");
    cs[1].row.credits_last = false;
    cs[1].row.busy = true;
    assert_eq!(why(&cs, false), "busy");
    assert_eq!(why(&cs, true), "session");
    cs[1].row.busy = false;
    cs[1].row.seat.known = true;
    cs[1].row.seat.used = 98.;
    assert_eq!(why(&cs, true), "spent");
    Arc::make_mut(&mut cs[1].provider).routing.insert(
        "routing".into(),
        serde_json::value::to_raw_value("order").unwrap(),
    );
    assert_eq!(why(&cs, true), "session");
    cs[1].row.rest = classify(
        Target {
            key: "b",
            model: "m",
            ..Default::default()
        },
        Reply {
            status: 429,
            headers: &Default::default(),
            body: b"rate limit",
            now: Timestamp::UNIX_EPOCH,
        },
        &Options::default(),
        &RestTable::default(),
    )
    .unwrap()
    .rest;
    assert_eq!(why(&cs, true), "resting");
    assert_eq!(choose(&t, &cs, ("strict", ""), true, 1).kept, Some(1));
    assert_eq!(choose(&t, &cs, ("off", ""), true, 1).why, "off");
}

#[test]
fn ordered_and_stand_in() {
    let t = Affinity::default();
    let mut cs = [route("a"), route("b")];
    cs[0].place = 1;
    cs[1].place = 2;
    cs[0].row.seat.known = true;
    cs[0].row.seat.used = 99.;
    assert!(stands_in(&cs[1], &cs));
    t.remember(key(), &cs[1], completion(1, &tokens(1024), true, 0));
    cs[0].row.seat.used = 92.;
    assert!(!stands_in(&cs[1], &cs));
    t.remember(key(), &cs[1], completion(2, &tokens(1024), false, 1));
    assert_eq!(choose(&t, &cs, ("", ""), false, 2).why, "back");
    assert_eq!(choose(&t, &cs, ("", ""), true, 2).why, "turn");
    assert_eq!(choose(&t, &cs, ("", "order"), false, 2).why, "order");
    assert_eq!(choose(&t, &cs, ("", "order"), false, 400000).why, "cold");
    assert_eq!(
        t.decide(
            key(),
            Policy {
                group: true,
                routing: "order",
                ..Default::default()
            },
            &cs,
            (400000, Mode::Advance)
        )
        .why,
        "order"
    );
    assert_eq!(choose(&t, &cs, ("turn", ""), false, 2).why, "new-turn");
}

#[test]
fn spread_reserves_and_rotates() {
    let t = Affinity::default();
    let mut cs = vec![route("a"), route("b"), route("c")];
    let spread = |k, cs: &[Candidate], routing| {
        t.decide(
            k,
            Policy {
                mode: "session",
                routing,
                ..Default::default()
            },
            cs,
            (0, Mode::Advance),
        )
        .promote
    };
    assert_eq!(spread(key(), &cs, ""), None);
    let other = session("other").key("one", "p");
    assert_eq!(spread(other, &cs, "order"), None);
    assert_eq!(spread(other, &cs, "usage"), Some(1));
    t.opened(other);
    cs[1].row.seat.known = true;
    cs[1].row.seat.used = 90.;
    cs[2].fallback = true;
    assert_eq!(spread(other, &cs, "pace"), None);
    t.opened(other);
    cs[1].row.seat.used = 0.;
    t.remember(key(), &cs[1], completion(1, &tokens(1), false, 0));
    let h = headers(&[("session_id", "thread"), ("x-claude-code-agent-id", "sub")]);
    let sub = Session::identify(&h, b"", &Request::default()).key("one", "p");
    assert_eq!(spread(sub, &cs, ""), Some(1));
    t.remember(sub, &cs[0], completion(1, &tokens(1), false, 0));
    assert_eq!(t.get(key(), 0).unwrap().key, "b");
    assert_eq!(t.get(sub, 0).unwrap().key, "a");
    assert!(t.get(session("thread").key("two", "p"), 0).is_none());
    let d = choose(&t, &cs, ("", "rotate"), false, 1);
    assert_eq!(d.promote, Some(0));
    cs[2].fallback = false;
    choose(&t, &cs, ("", "rotate"), false, 1).apply(&mut Scheduler::default(), &mut cs);
    assert_eq!(cs[0].row.key, "c");
    assert!(cs[0].row.turn);
    assert_eq!(choose(&t, &cs, ("", "rotate"), true, 1).kept, Some(2));
}
