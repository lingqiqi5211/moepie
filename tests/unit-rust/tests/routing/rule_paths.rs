use super::*;

#[test]
fn kept_outsider_reports_unready_targets() {
    let cfg = snap(
        json!({"groups":[{"id":"g","members":["a/x","b/x"],"rules":[{"use":"b/x","tokens":1}]}]}),
    );
    let (g, ms) = cfg.find("group/g").unwrap();
    let mut rests = RestTable::default();
    rests.record(rest("bx", 9), at(0));
    let q = RuleRequest {
        tokens: 1,
        ..Default::default()
    };
    let mut plan = Scheduler::default().group(
        GroupSelection {
            group: g,
            members: ms,
        },
        &q,
        &planning(&rests, &Default::default()),
        pool,
    );
    let mut hit = decide_rule(
        g,
        &q,
        Turn::Held {
            number: 1,
            target: "b/x",
            intent: "",
        },
        0,
        &Default::default(),
    );
    plan.apply_rule(ms, &mut hit, true);
    assert_eq!(keys(&plan), ["ax", "bx"]);
    assert!(hit.held && hit.unready);
    assert!(hit.instead.is_empty());
}

#[test]
fn named_and_partly_shared_rules() {
    let q = RuleRequest {
        tokens: 1,
        ..Default::default()
    };
    for (target, second, want) in [
        ("b/x", "b/x", vec!["bx", "ax"]),
        ("group/two", "group/two", vec!["bx", "ay", "ax"]),
    ] {
        let cfg = snap(json!({"groups":[
            {"id":"g","routing":"order","members":["group/one",second],"rules":[{"use":target,"tokens":1}]},
            {"id":"one","routing":"order","members":["a/x","b/x"]},
            {"id":"two","routing":"order","members":["b/x","a/y"]}
        ]}));
        let (g, ms) = cfg.find("group/g").unwrap();
        let mut plan = Scheduler::default().group(
            GroupSelection {
                group: g,
                members: ms,
            },
            &q,
            &planning(&Default::default(), &Default::default()),
            pool,
        );
        let mut hit = decide_rule(g, &q, Turn::Start, 0, &Default::default());
        plan.apply_rule(ms, &mut hit, false);
        assert_eq!(keys(&plan), want);
        let picked = &plan.rows[0].member;
        assert_eq!(picked.id, target);
        assert_eq!(picked.via.is_empty(), target == "b/x");
        assert_eq!(plan.rows.last().unwrap().member.id, "group/one");
    }
}

#[test]
fn three_level_rule_keeps_alternate_paths() {
    let cfg = snap(json!({"groups":[
        {"id":"g","members":["group/middle"]},
        {"id":"middle","routing":"order","members":["group/one","group/two"],"rules":[{"use":"group/two","tokens":1}]},
        {"id":"one","routing":"order","members":["a/x","b/x"]},
        {"id":"two","routing":"order","members":["b/x","a/x"]}
    ]}));
    let (g, ms) = cfg.find("group/g").unwrap();
    let q = RuleRequest {
        tokens: 1,
        ..Default::default()
    };
    let mut plan = Scheduler::default().group(
        GroupSelection {
            group: g,
            members: ms,
        },
        &q,
        &planning(&Default::default(), &Default::default()),
        pool,
    );
    assert_eq!(keys(&plan), ["ax", "bx"]);
    let rel: Vec<_> = ms.iter().map(|m| m.below(1).unwrap()).collect();
    let mut hit = decide_rule(&ms[0].via[0], &q, Turn::Start, 0, &Default::default());
    plan.apply_rule(&rel, &mut hit, false);
    assert_eq!(keys(&plan), ["bx", "ax"]);
    let first = &plan.rows[0].member;
    assert_eq!(first.path, ["group/middle", "group/two", "b/x"]);
    assert_eq!(first.at, rel[1].member_in("group/two").unwrap().at);
    assert_eq!(
        first.below(1).unwrap().member_in("group/one").unwrap().at,
        rel[1].at
    );
}
