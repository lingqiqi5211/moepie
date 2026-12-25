use moepie_core::routes::groups::*;
use serde_json::{from_value, json};
use std::sync::Arc;

#[test]
fn routing_defaults() {
    let g = Group::default();
    let p = g.policy(&Defaults::default());
    assert_eq!((p.patience, p.first_token, p.sink), (60, 0, false));
    let mut d = Defaults {
        first_token: 45,
        patience: 200,
        sink: true,
        ..Default::default()
    };
    let p = g.policy(&d);
    assert_eq!((p.patience, p.first_token, p.sink), (200, 45, true));
    let own = Group {
        first_token: -1,
        patience: -1,
        no_sink: true,
        ..Default::default()
    };
    let p = own.policy(&d);
    assert_eq!((p.patience, p.first_token, p.sink), (0, -1, false));
    d.first_token = 601;
    assert!(d.validate().is_err());
    d.first_token = 0;
    d.patience = -2;
    assert!(d.validate().is_err());
    d.patience = 241;
    assert!(d.validate().is_err());
    assert_eq!(g.policy(&d).patience, 240);
}
#[test]
fn rule_predicates() {
    let mut g:Group=from_value(json!({"rules":[{"use":"a","images":true,"intent":"read"},{"use":"b","tokens":8,"effort":"high","agents":["cli"],"compact":true,"intent":"Code","folders":["C:\\work"],"exceptFolders":["/mnt/c/work/no"]},{"use":"c","intent":"code"},{"use":"d","effort":"on"},{"use":"e","intent":"later"}]})).unwrap();
    let mut q = RuleRequest {
        tokens: 8,
        agent: "CLI".into(),
        effort: "xhigh".into(),
        compact: true,
        folder: "/mnt/C/Work/project/../yes".into(),
        ..Default::default()
    };
    assert_eq!(g.intents(&q), ["Code"]);
    assert_eq!(g.match_rule(&q), Some(3));
    q.intent = "CODE".into();
    assert_eq!(g.match_rule(&q), Some(1));
    let r = &g.rules[1];
    assert_eq!(
        r.conditions(),
        [
            "tokens ≥ 8",
            "effort ≥ high",
            "agent cli",
            "intent \"Code\"",
            "compacting",
            "folder C:\\work",
            "not folder /mnt/c/work/no"
        ]
    );
    for mut miss in [
        RuleRequest {
            tokens: 7,
            ..q.clone()
        },
        RuleRequest {
            effort: "medium".into(),
            ..q.clone()
        },
        RuleRequest {
            agent: "other".into(),
            ..q.clone()
        },
        RuleRequest {
            compact: false,
            ..q.clone()
        },
        RuleRequest {
            folder: "C:/work/no/deep".into(),
            ..q.clone()
        },
        RuleRequest {
            folder: "C:/worker".into(),
            ..q.clone()
        },
    ] {
        assert!(!r.matches(&miss));
        miss.images = true;
        assert_eq!(g.intents(&miss)[0], "read");
    }
    q.effort.clear();
    q.thinking = true;
    assert!(g.rules[3].matches(&q));
    q.thinking = false;
    assert!(!g.rules[3].matches(&q));
    assert!(!Rule::default().matches(&q));
    g.routing = "manual".into();
    assert!(g.live().is_empty());
    assert!(g.intents(&q).is_empty());
}
#[test]
fn rule_targets() {
    let g:Group=from_value(json!({"rules":[{"use":"a","more":["b"],"images":true,"useEffort":"high"},{"use":"b","more":["d","a"],"images":true},{"use":"c","tokens":100},{"use":"d","more":["e"],"images":true}]})).unwrap();
    let q = RuleRequest {
        images: true,
        ..Default::default()
    };
    let r = &g.rules[0];
    assert_eq!(g.match_rule(&q), Some(0));
    assert_eq!(r.uses(), ["a", "b"]);
    assert_eq!(r.use_effort, "high");
    assert_eq!(g.then_uses(&q, 1, &r.uses()), ["d", "e"]);
    assert_eq!(g.then_uses(&q, 3, &[]), ["d", "e"]);
    let left = r.without("a").unwrap();
    assert_eq!(left.target, "b");
    assert!(left.without("b").is_none());
    assert!(serde_json::to_value(left).unwrap().get("more").is_none());
}
#[test]
fn rule_windows() {
    let mut w:TimeWindow=from_value(json!({"from":"22:00","to":"06:00","days":["mon","tue","wed","sat","sun"],"zone":"Asia/Shanghai"})).unwrap();
    assert_eq!(w.text(), "22:00–06:00 Mon–Wed,Sat,Sun (Asia/Shanghai)");
    for (t, ok) in [
        ("2026-09-30T13:59Z", false),
        ("2026-09-30T14:00Z", true),
        ("2026-09-30T21:59Z", true),
        ("2026-09-30T22:00Z", false),
        ("2026-10-01T14:00Z", false),
        // Friday morning in Shanghai belongs to Thursday's excluded window.
        ("2026-10-01T17:00Z", false),
    ] {
        assert_eq!(w.holds(Some(t.parse().unwrap())), ok, "{t}");
    }
    w.from = "06:00".into();
    assert!(w.holds(Some("2026-09-30T04:00Z".parse().unwrap())));
    assert!(!w.holds(None));
    w.zone = "Unknown/Nowhere".into();
    assert!(!w.holds(Some("2026-09-30T04:00Z".parse().unwrap())));
    w.days.clear();
    w.zone.clear();
    w.to = "07:00".into();
    let wall = jiff::tz::TimeZone::system()
        .to_timestamp(jiff::civil::date(2026, 9, 28).at(6, 40, 0, 0))
        .unwrap();
    assert!(w.holds(Some(wall)));
    assert!(serde_json::to_value(&w).unwrap().get("zone").is_none());
    w.zone = "America/New_York".into();
    w.from = "09:00".into();
    w.to = "10:00".into();
    assert!(w.holds(Some("2026-07-01T13:00Z".parse().unwrap())));
    assert!(!w.holds(Some("2026-01-01T13:00Z".parse().unwrap())));
}
#[test]
fn pause_paths() {
    let sub:Group=from_value(json!({"id":"sub","rules":[{"use":"a/x","pause":true,"agents":["cli"],"folders":["~/src"]}]})).unwrap();
    assert!(!sub.ruled());
    let mut g = Group::default();
    let m = Member {
        provider: "a".into(),
        model: "x".into(),
        effort: "high".into(),
        id: "group/sub".into(),
        path: vec!["group/sub".into(), "a/x".into()],
        via: vec![Arc::new(sub)],
        ..Default::default()
    };
    let ms = [m];
    let mut q = RuleRequest {
        agent: "CLI".into(),
        folder: r"\\wsl.localhost\Linux\home\dev\src\code".into(),
        home: "/home/dev".into(),
        ..Default::default()
    };
    assert!(g.pauses_by_folder(&ms));
    let (kept, p) = g.paused_out(&ms, &q);
    assert!(kept.is_empty());
    assert_eq!(
        (p[0].member.as_str(), p[0].rule, p[0].group.as_str()),
        ("a/x:high", 1, "sub")
    );
    assert_eq!(p[0].folder, q.folder);
    q.folder = "/home/dev/src2".into();
    assert_eq!(g.paused_out(&ms, &q).0.len(), 1);
    g.rules
        .push(from_value(json!({"use":"group/sub","pause":true,"agents":["cli"]})).unwrap());
    assert_eq!(g.match_rule(&q), None);
    assert_eq!(g.paused_out(&ms, &q).1[0].group, "");
}
