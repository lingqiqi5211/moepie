mod groups;
use groups::{group, paths, snap};
use jiff::Timestamp;
use moepie_core::{
    allowance::{Allowance, FRESH_PACE, Limit},
    outage::{Options, Reason, Reply, Rest, RestTable, Target, classify},
    pricing::{Peak, Price, PriceLookup, Rates},
    providers::Protocol,
    routes::{groups::*, *},
};
use serde_json::json;
use std::time::Duration;
fn at(t: i64) -> Timestamp {
    Timestamp::from_second(t).unwrap()
}
fn planning<'a>(r: &'a RestTable, d: &'a Defaults) -> Planning<'a> {
    Planning {
        now: at(0),
        rests: r,
        defaults: d,
        prices: None,
        mode: Mode::Advance,
    }
}
fn key(k: &str) -> Candidate<'_> {
    Candidate {
        key: k,
        ..Default::default()
    }
}
fn pool(m: &Member) -> Pool<'static> {
    let k = match (m.provider.as_str(), m.model.as_str()) {
        ("a", "x") => "ax",
        ("a", "y") => "ay",
        ("b", "z") => "bz",
        _ => "bx",
    };
    Pool {
        candidates: vec![key(k)],
        ..Default::default()
    }
}
fn keys(p: &Plan) -> Vec<&str> {
    p.rows.iter().map(|r| r.key.as_str()).collect()
}
fn rest(k: &str, until: i64) -> Rest {
    let mut r = classify(
        Target {
            key: k,
            model: "x",
            ..Default::default()
        },
        Reply {
            status: 429,
            headers: &Default::default(),
            body: b"rate limit",
            now: at(0),
        },
        &Options::default(),
        &RestTable::default(),
    )
    .unwrap()
    .rest
    .unwrap();
    assert_eq!(r.reason, Reason::Rate);
    r.until = at(until);
    r
}
fn used(n: f64) -> Allowance {
    Allowance {
        limits: vec![Limit {
            used: n,
            resets: Some(at(7200)),
            ..Default::default()
        }],
        ..Default::default()
    }
}

#[test]
fn readings() {
    let r = RestTable::default();
    let d = Defaults::default();
    let p = planning(&r, &d);
    let snap = snap(json!({"groups":[{"id":"g","members":["a/x","a/y","b/x"]}]}));
    let (g, ms) = snap.find("group/g").unwrap();
    let mut info = used(91.);
    let l = &mut info.limits[0];
    l.model = "x".into();
    l.balance = Some(19.);
    l.unit = "usd".into();
    l.credits = true;
    l.runs_out = Some(at(4600));
    l.span = Duration::from_secs(604800);
    let mut s = Scheduler::default();
    s.samples.served("a@a", 34, at(0));
    let plan = s.group(
        GroupSelection {
            group: g,
            members: ms,
        },
        &Default::default(),
        &p,
        |m| {
            let a = Candidate {
                agent: "cli",
                usage_agent: "codex",
                route: "a",
                allowance: Some(&info),
                spend_credits: true,
                ..key("a@a")
            };
            let b = Candidate {
                agent: "claude",
                ..key("b")
            };
            Pool {
                candidates: vec![if m.provider == "a" { a } else { b }],
                ..Default::default()
            }
        },
    );
    assert_eq!(paths(ms), ["a/x", "a/y", "b/x"]);
    assert_eq!(plan.rows[0].key, "b");
    let b = &plan.rows[0].seat;
    assert!(b.learns && !b.known);
    assert_eq!(b.pace, FRESH_PACE);
    let y = &plan.rows[1].seat;
    assert_eq!(y.used, 0.);
    assert!(y.wallet.is_none());
    let x = &plan.rows[2].seat;
    assert_eq!(x.key, "a");
    assert!(x.known && x.credits);
    assert_eq!(x.used, 91.);
    assert_eq!(x.tokens, 34.);
    assert_eq!(x.wallet, Some(("codex\0usd".into(), 19.)));
    assert_eq!(x.soon, [Some(at(4600))]);
    assert_eq!(x.lapse, Some(at(4600)));
    let lone = s.provider(
        &ms[0],
        Pool {
            candidates: vec![Candidate {
                allowance: Some(&info),
                spend_credits: true,
                agent: "other",
                ..key("k")
            }],
            ..Default::default()
        },
        &p,
    );
    assert!(!lone.rows[0].seat.credits);
    assert_eq!(lone.rows[0].seat.used, 91.);
}

#[test]
fn selection_reasons() {
    let mut r = RestTable::default();
    for (k, t) in [("a", 9), ("b", 5), ("c", 5)] {
        r.record(rest(k, t), at(0));
    }
    let d = Defaults::default();
    let p = planning(&r, &d);
    let mut s = Scheduler::default();
    let m = Member::default();
    let skip = |reason| Candidate {
        skip: Some(reason),
        ..key("excluded")
    };
    let mut candidates: Vec<_> = [
        Skip::Held,
        Skip::Capped,
        Skip::Disabled,
        Skip::Planless,
        Skip::Unlisted,
        Skip::Unavailable,
    ]
    .into_iter()
    .map(skip)
    .collect();
    candidates.extend([
        key("a"),
        key("b"),
        key("c"),
        Candidate {
            credits_last: true,
            ..key("last")
        },
        Candidate {
            busy: true,
            ..key("busy")
        },
        key("ready"),
    ]);
    let mut plan = s.provider(
        &m,
        Pool {
            routing: "order",
            candidates,
            ..Default::default()
        },
        &p,
    );
    assert_eq!(keys(&plan), ["ready", "busy", "a", "b", "c", "last"]);
    assert_eq!(
        plan.out.iter().map(|o| o.reason).collect::<Vec<_>>(),
        [
            Skip::Held,
            Skip::Capped,
            Skip::Disabled,
            Skip::Planless,
            Skip::Unlisted,
            Skip::Unavailable
        ]
    );
    plan.probe_one();
    assert_eq!(keys(&plan), ["ready", "busy", "b", "last"]);
    assert_eq!(
        plan.out
            .iter()
            .filter(|o| o.reason == Skip::Cooling)
            .count(),
        2
    );
    let mut plan = s.provider(
        &m,
        Pool {
            candidates: vec![key("a"), key("d"), key("e")],
            max_accounts: 1,
            ..Default::default()
        },
        &p,
    );
    assert_eq!(keys(&plan), ["d", "e", "a"]);
    assert_eq!(
        plan.rows.iter().map(|r| r.reserve).collect::<Vec<_>>(),
        [0, 1, 1]
    );
    plan.probe_one();
    assert_eq!(plan.rows.len(), 3);
    for reason in [Skip::Unlisted, Skip::Planless] {
        let mut one = s.provider(
            &m,
            Pool {
                candidates: vec![Candidate {
                    skip: Some(reason),
                    ..key("a")
                }],
                ..Default::default()
            },
            &p,
        );
        one.probe_one();
        assert_eq!(keys(&one), ["a"]);
    }
}

#[test]
fn provider_units() {
    let (r, d) = (RestTable::default(), Defaults::default());
    let p = planning(&r, &d);
    let mut s = Scheduler::default();
    let api = |k, protocol| Candidate {
        protocol: Some(protocol),
        ..key(k)
    };
    for (model, expected) in [
        ("p/claude-4", ["a", "b", "c"]),
        ("gpt-5", ["c", "a", "b"]),
        ("o3", ["c", "a", "b"]),
    ] {
        let m = Member {
            model: model.into(),
            ..Default::default()
        };
        let got = s.provider(
            &m,
            Pool {
                candidates: vec![
                    api("c", Protocol::Chat),
                    api("a", Protocol::Messages),
                    api("b", Protocol::Messages),
                ],
                ..Default::default()
            },
            &p,
        );
        assert_eq!(keys(&got), expected);
        assert!(got.rows[2].aside);
    }
    let cfg = snap(
        json!({"groups":[{"id":"outer","routing":"free","members":["group/inner","b/z"]},{"id":"inner","members":["a/x","b/x"]}]}),
    );
    let (g, ms) = cfg.find("group/outer").unwrap();
    for (expected, ts) in [
        (["bx", "a1", "a2", "bz"], true),
        (["bx", "a2", "a1", "bz"], false),
    ] {
        let plan = s.group(
            GroupSelection {
                group: g,
                members: ms,
            },
            &Default::default(),
            &p,
            |m| {
                if m.provider == "a" {
                    Pool {
                        routing: "rotate",
                        candidates: vec![key("a1"), key("a2")],
                        ..Default::default()
                    }
                } else {
                    let mut b = pool(m);
                    b.candidates[0].free = m.model == "x";
                    b
                }
            },
        );
        assert_eq!(keys(&plan), expected);
        assert_eq!(plan.rows[1].key == "a1", ts);
        assert!(plan.rows[1].turn);
    }
}

#[test]
fn weighted_groups() {
    let cfg = snap(
        json!({"groups":[{"id":"outer","routing":"weight","members":["a/x","a/y","group/inner"],"weights":{"a/x":3,"group/inner":4}},{"id":"inner","routing":"order","members":["b/x","b/z"]}]}),
    );
    let (g, ms) = cfg.find("group/outer").unwrap();
    let mut s = Scheduler::default();
    let low = used(93.);
    for (n, cool, keep, want) in [
        (200, false, false, [75, 25, 100]),
        (100, true, false, [0, 20, 80]),
        (80, false, true, [30, 10, 40]),
    ] {
        let mut r = RestTable::default();
        if cool {
            r.record(rest("ax", 7), at(0));
        }
        let d = Defaults::default();
        let p = planning(&r, &d);
        let mut got = [0; 3];
        for i in 0..n {
            let plan = s.group(
                GroupSelection {
                    group: g,
                    members: ms,
                },
                &Default::default(),
                &p,
                |m| {
                    let mut v = pool(m);
                    if m.provider == "b" {
                        v.candidates[0].allowance = Some(&low);
                    }
                    v
                },
            );
            let k = keys(&plan);
            let j = k.iter().position(|&x| x == "bx").unwrap();
            assert_eq!(k[j + 1], "bz");
            assert_eq!(plan.rows[j].share, if cool { 0.8 } else { 0.5 });
            let at = if keep && i % 8 == 0 {
                let at = k.iter().position(|&x| x == "ay").unwrap();
                s.kept(&plan, at);
                at
            } else {
                0
            };
            got[match k[at] {
                "ax" => 0,
                "ay" => 1,
                _ => 2,
            }] += 1;
        }
        assert_eq!(got, want);
    }
}

#[test]
fn sink_scope() {
    let (r, d) = (RestTable::default(), Defaults::default());
    let p = planning(&r, &d);
    let mut s = Scheduler::default();
    let make = |s: &mut Scheduler, model: &str, routing: &str| {
        s.provider(
            &Member {
                model: model.into(),
                ..Default::default()
            },
            Pool {
                routing,
                sink: true,
                candidates: vec![key("a"), key("b"), key("c")],
                ..Default::default()
            },
            &p,
        )
    };
    let initial = make(&mut s, "x", "order");
    let row = &initial.rows[0];
    let mut a = rest("a", 7);
    s.note_rest(row, &a, true, at(0));
    assert_eq!(keys(&make(&mut s, "x", "order")), ["a", "b", "c"]);
    a.reason = Reason::Quota;
    s.note_rest(row, &a, false, at(0));
    assert_eq!(keys(&make(&mut s, "x", "order")), ["a", "b", "c"]);
    a.reason = Reason::Rate;
    s.note_rest(row, &a, false, at(1));
    s.sink("b/x", at(0));
    assert_eq!(keys(&make(&mut s, "x", "order")), ["c", "a", "b"]);
    assert_eq!(keys(&make(&mut s, "y", "order")), ["b", "c", "a"]);
    for routing in ["rotate", "manual", "weight"] {
        assert_eq!(keys(&make(&mut s, "x", routing)), ["a", "b", "c"]);
    }
    s.sink("a/x", at(2));
    let t = make(&mut s, "x", "order");
    assert_eq!(keys(&t), ["c", "b", "a"]);
    assert_eq!(t.rows[2].sunk, Some(at(2)));
    s.unsink("a/x", false);
    assert_eq!(keys(&make(&mut s, "x", "order")), ["c", "a", "b"]);
    s.unsink("a", true);
    s.unsink("b", true);
    assert_eq!(keys(&make(&mut s, "x", "order")), ["a", "b", "c"]);
    let q = make(&mut s, "y", "drain");
    a.reason = Reason::Credit;
    s.note_rest(&q.rows[0], &a, false, at(0));
    assert_eq!(keys(&make(&mut s, "y", "drain")), ["b", "c", "a"]);
}

#[test]
fn nested_sink() {
    for (inner, middle, outer, want) in [
        (true, false, false, ["ay", "ax", "bx", "bz"]),
        (false, true, false, ["ay", "bx", "ax", "bz"]),
        (false, false, true, ["ay", "bx", "bz", "ax"]),
        (false, false, false, ["ax", "ay", "bx", "bz"]),
    ] {
        let cfg = snap(
            json!({"groups":[{"id":"g","routing":"order","members":["group/m","b/z"],"noSink":!outer},{"id":"m","routing":"order","members":["group/i","b/x"],"noSink":!middle},{"id":"i","routing":"order","members":["a/x","a/y"],"noSink":!inner}]}),
        );
        let (g, ms) = cfg.find("group/g").unwrap();
        let mut s = Scheduler::default();
        s.sink("ax", at(0));
        let got = s.group(
            GroupSelection {
                group: g,
                members: ms,
            },
            &Default::default(),
            &planning(
                &RestTable::default(),
                &Defaults {
                    sink: true,
                    ..Default::default()
                },
            ),
            pool,
        );
        assert_eq!(keys(&got), want);
    }
}

struct Prices;
impl PriceLookup for Prices {
    fn price(&self, provider: &str, model: &str, _: Timestamp) -> Option<Price> {
        let (input, peak) = match (provider, model) {
            ("a", "x") => (1., Peak::Weekdays),
            ("a", "y") => (1.5, Peak::None),
            _ => return None,
        };
        Some(Price {
            base: Rates {
                input,
                ..Default::default()
            },
            peak,
            ..Default::default()
        })
    }
}
#[test]
fn preview() {
    let (r, d) = (RestTable::default(), Defaults::default());
    let mut p = planning(&r, &d);
    let cfg = snap(
        json!({"groups":[{"id":"g","members":["a/x","a/y","b/x"],"weights":{"a/x":2},"affinity":"session"}]}),
    );
    let (g, ms) = cfg.find("group/g").unwrap();
    let mut g = g.clone();
    let mut s = Scheduler::default();
    for strategy in ["rotate", "weight"] {
        g.routing = strategy.into();
        for _ in 0..5 {
            p.mode = Mode::Peek;
            let got = s.group(
                GroupSelection {
                    group: &g,
                    members: ms,
                },
                &Default::default(),
                &p,
                pool,
            );
            assert_eq!(got.stays, "session");
            if strategy == "weight" {
                for row in &got.rows {
                    assert_eq!(row.share, if row.key == "ax" { 0.5 } else { 0.25 });
                }
            }
            assert_eq!(
                keys(&got),
                keys(&s.group(
                    GroupSelection {
                        group: &g,
                        members: ms
                    },
                    &Default::default(),
                    &p,
                    pool
                ))
            );
            p.mode = Mode::Advance;
            assert_eq!(
                keys(&got),
                keys(&s.group(
                    GroupSelection {
                        group: &g,
                        members: ms
                    },
                    &Default::default(),
                    &p,
                    pool
                ))
            );
            assert!(got.rows[0].turn);
        }
    }
    p.mode = Mode::Peek;
    p.prices = Some(&Prices);
    g.routing = "cheap".into();
    assert_eq!(
        keys(&s.group(
            GroupSelection {
                group: &g,
                members: ms
            },
            &Default::default(),
            &p,
            pool
        )),
        ["ax", "ay", "bx"]
    );
    p.now = at(7200);
    let peak = s.group(
        GroupSelection {
            group: &g,
            members: ms,
        },
        &Default::default(),
        &p,
        pool,
    );
    assert_eq!(keys(&peak), ["ay", "ax", "bx"]);
    assert!(peak.rows[1].peak);
    assert_eq!(peak.rows[1].seat.price.unwrap().input, 2.);
    for (id, expect) in [
        ("fit", Some("fit")),
        ("plugin/unavailable", None),
        ("manual", Some("manual")),
    ] {
        g.routing = id.into();
        g.pick = "a/y".into();
        let out = s.group(
            GroupSelection {
                group: &g,
                members: &cfg.members_of(&g),
            },
            &Default::default(),
            &p,
            pool,
        );
        assert_eq!(out.depends, expect);
        assert_eq!(
            keys(&out),
            if id == "manual" {
                vec!["ay"]
            } else {
                vec!["ax", "ay", "bx"]
            }
        );
    }
}

#[test]
fn speed_plan() {
    let (r, d) = (RestTable::default(), Defaults::default());
    let p = planning(&r, &d);
    let mut s = Scheduler::default();
    let cfg = snap(json!({"groups":[{"id":"g","routing":"fast","members":["a/x","b/x","a/y"]}]}));
    let (g, ms) = cfg.find("group/g").unwrap();
    s.samples.note(
        "bx",
        "x",
        Timing {
            ttft_ms: 98,
            decode: None,
        },
        at(0),
    );
    s.samples.note(
        "ax",
        "x",
        Timing {
            ttft_ms: 800,
            decode: None,
        },
        at(0),
    );
    for i in 0..18 {
        let plan = s.group(
            GroupSelection {
                group: g,
                members: ms,
            },
            &Default::default(),
            &p,
            pool,
        );
        assert_eq!(plan.rows[0].key, if i == 17 { "ay" } else { "bx" });
        if i < 13 {
            s.kept(&plan, 0);
        }
    }
}

#[test]
fn paused_members() {
    let (r, d) = (RestTable::default(), Defaults::default());
    let p = planning(&r, &d);
    let mut s = Scheduler::default();
    let cfg = snap(
        json!({"groups":[{"id":"g","members":["a/x","b/x"],"rules":[{"use":"a/x","pause":true,"folders":["/work"]},{"use":"b/x","pause":true,"agents":["cli"]},{"use":"a/x","tokens":1}]}]}),
    );
    let (g, ms) = cfg.find("group/g").unwrap();
    let mut q = RuleRequest {
        tokens: 2,
        folder: "/work/sub".into(),
        ..Default::default()
    };
    let mut plan = s.group(
        GroupSelection {
            group: g,
            members: ms,
        },
        &q,
        &p,
        pool,
    );
    let mut h = decide_rule(g, &q, Turn::Start, 0, &Default::default());
    plan.apply_rule(ms, &mut h, false);
    assert!(h.unready);
    assert_eq!(keys(&plan), ["bx"]);
    assert_eq!(plan.out[0].reason, Skip::Paused);
    assert!(plan.paused[0].by_folder);
    q.agent = "cli".into();
    let empty = s.group(
        GroupSelection {
            group: g,
            members: ms,
        },
        &q,
        &p,
        |_| panic!("resolved paused member"),
    );
    assert_eq!(empty.paused.len(), 2);
    assert!(empty.rows.is_empty());
}

#[test]
fn held_rules() {
    let g = group(
        json!({"rules":[{"use":"big","tokens":80,"intent":"code"},{"use":"small","tokens":1}]}),
    );
    let q = RuleRequest {
        tokens: 12,
        ..Default::default()
    };
    let contexts = [("small".into(), 100), ("big".into(), 1000)].into();
    let held = Turn::Held {
        number: 2,
        target: "small",
        intent: "code",
    };
    let h = decide_rule(&g, &q, held, 94, &contexts);
    assert!(h.held && !h.grown);
    assert_eq!(h.targets, ["small"]);
    let h = decide_rule(&g, &q, held, 95, &contexts);
    assert!(h.grown && !h.held);
    assert_eq!(h.targets, ["big"]);
    assert_eq!(h.then, ["small"]);
    assert!(decide_rule(&g, &q, Turn::Unseen, 1, &contexts).waits);
    assert!(
        decide_rule(
            &g,
            &q,
            Turn::Held {
                number: 2,
                target: "gone",
                intent: ""
            },
            1,
            &contexts
        )
        .waits
    );
    let q = RuleRequest {
        intent: "code".into(),
        ..q
    };
    assert_eq!(decide_rule(&g, &q, Turn::Start, 80, &contexts).number, 1);
    assert!(decide_rule(&g, &q, Turn::Unseen, 95, &contexts).grown);
    let g = group(json!({"rules":[{"use":"small","more":["big"],"compact":true}]}));
    let q = RuleRequest { compact: true, ..q };
    let h = decide_rule(&g, &q, held, 101, &contexts);
    assert_eq!(h.small, ["small"]);
    assert_eq!(h.targets, ["big"]);
}

#[test]
fn rule_priority() {
    let (mut r, d) = (RestTable::default(), Defaults::default());
    let mut s = Scheduler::default();
    let cfg = snap(
        json!({"groups":[{"id":"g","routing":"order","members":["a/x","b/x","b/z","a/y"],"rules":[{"use":"a/y","more":["b/z"],"images":true,"agents":["cli"],"effort":"high","useEffort":"low"},{"use":"b/x","tokens":1}]}]}),
    );
    let (g, ms) = cfg.find("group/g").unwrap();
    let q = RuleRequest {
        images: true,
        agent: "CLI".into(),
        effort: "max".into(),
        tokens: 7,
        ..Default::default()
    };
    for (k, want, instead, unready) in [
        ("", ["ay", "bz", "bx", "ax"], "", false),
        ("ay", ["bz", "bx", "ax", "ay"], "b/z", false),
        ("bz", ["bx", "ax", "bz", "ay"], "b/x", true),
    ] {
        if !k.is_empty() {
            r.record(rest(k, 9), at(0));
        }
        let mut plan = s.group(
            GroupSelection {
                group: g,
                members: ms,
            },
            &q,
            &planning(&r, &d),
            pool,
        );
        let mut hit = decide_rule(g, &q, Turn::Start, 0, &Default::default());
        assert_eq!(hit.use_effort, "low");
        plan.apply_rule(ms, &mut hit, false);
        assert_eq!(keys(&plan), want);
        assert_eq!(hit.instead, instead);
        assert_eq!(hit.unready, unready);
    }
    let mut plan = s.group(
        GroupSelection {
            group: g,
            members: ms,
        },
        &q,
        &planning(&RestTable::default(), &d),
        |m| {
            if m.model == "y" {
                Pool {
                    candidates: vec![key("fresh"), key("kept")],
                    ..Default::default()
                }
            } else {
                pool(m)
            }
        },
    );
    plan.rows.rotate_right(1);
    let mut hit = decide_rule(
        g,
        &q,
        Turn::Held {
            number: 1,
            target: "a/y",
            intent: "",
        },
        0,
        &Default::default(),
    );
    plan.apply_rule(ms, &mut hit, true);
    assert_eq!(keys(&plan), ["kept", "fresh", "bz", "bx", "ax"]);
}

#[path = "routing/rule_paths.rs"]
mod rule_paths;

#[test]
fn nested_rules() {
    let (r, d) = (RestTable::default(), Defaults::default());
    let p = planning(&r, &d);
    let mut s = Scheduler::default();
    let q = RuleRequest {
        tokens: 1,
        ..Default::default()
    };
    for shared in [true, false] {
        let first = if shared {
            vec!["a/x", "b/x"]
        } else {
            vec!["a/y"]
        };
        let cfg = snap(
            json!({"groups":[{"id":"g","routing":"order","members":["group/one","group/two"],"rules":[{"use":"group/two","tokens":1}]},{"id":"one","members":first},{"id":"two","routing":"rotate","members":["b/x","a/x"],"rules":[{"use":"a/x","tokens":1}]}]}),
        );
        let (g, ms) = cfg.find("group/g").unwrap();
        for turn in 0..2 {
            let mut plan = s.group(
                GroupSelection {
                    group: g,
                    members: ms,
                },
                &q,
                &p,
                pool,
            );
            let mut h = decide_rule(g, &q, Turn::Start, 0, &Default::default());
            plan.apply_rule(ms, &mut h, false);
            assert_eq!(
                keys(&plan)[0],
                if shared || turn == 0 { "bx" } else { "ax" }
            );
            assert_eq!(plan.rows[0].member.id, "group/two");
            assert_eq!(plan.rows[0].member.via[0].id, "two");
            let rel: Vec<_> = plan
                .rows
                .iter()
                .filter(|r| r.member.id == "group/two")
                .map(|r| r.member.below(1).unwrap())
                .collect();
            let mut h = decide_rule(
                &plan.rows[0].member.via[0],
                &q,
                Turn::Start,
                0,
                &Default::default(),
            );
            plan.apply_rule(&rel, &mut h, false);
            assert_eq!(keys(&plan)[0], "ax");
            assert_eq!(plan.rows[0].member.path, ["group/two", "a/x"]);
        }
    }
}
