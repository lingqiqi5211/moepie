use super::*;
use crate::{
    outage::RestTable,
    routes::{
        Candidate, Mode, Planning, Pool, Scheduler,
        groups::{Defaults, Member},
    },
};

fn day(n: i64) -> Timestamp {
    Timestamp::from_second(n * 86400).unwrap()
}

#[test]
fn reclaim_zero_usage_only() {
    let mut samples = Samples::default();
    for n in 0..4094 {
        samples.served(&format!("retired-{n}"), 100, day(0));
    }
    samples.served("active", 4096, day(49));
    samples.served("future", 17, day(51));
    let tokens = samples.tokens("active", day(50));
    assert!(tokens > 0.);
    samples.served("new", 7, day(50));
    assert_eq!(samples.usage.len(), 3);
    assert_eq!(samples.tokens("active", day(50)), tokens);
    assert_eq!(samples.tokens("future", day(50)), 17.);
    assert_eq!(samples.tokens("new", day(50)), 7.);
}

#[test]
fn reclaim_idle_sink_keeps_planned_keys_and_model_order() {
    let mut s = Scheduler::default();
    s.sink("a", day(0));
    s.sink("b/x", day(1));
    s.sink("a/x", day(2));
    for n in 0..4093 {
        s.sink(&format!("gone-{n}/x"), day(0));
    }
    let plan = |s: &mut Scheduler, model: &str, mode| {
        s.provider(
            &Member {
                model: model.into(),
                ..Default::default()
            },
            Pool {
                routing: "order",
                sink: true,
                candidates: ["a", "b", "c"]
                    .map(|key| Candidate {
                        key,
                        ..Default::default()
                    })
                    .into(),
                ..Default::default()
            },
            &Planning {
                now: day(50),
                mode,
                rests: &RestTable::default(),
                defaults: &Defaults::default(),
                prices: None,
            },
        )
    };
    let order = |s: &mut Scheduler, model, mode| {
        plan(s, model, mode)
            .rows
            .into_iter()
            .map(|r| (r.key, r.sunk))
            .collect::<Vec<_>>()
    };
    let expected = vec![
        ("c".to_owned(), None),
        ("b".into(), Some(day(1))),
        ("a".into(), Some(day(2))),
    ];
    assert_eq!(order(&mut s, "x", Mode::Peek), expected);
    assert_eq!(
        order(&mut s, "y", Mode::Peek)[2],
        ("a".into(), Some(day(0)))
    );
    s.sink("new", day(50));
    assert_eq!(s.sunk.len(), 1);
    assert_eq!(
        order(&mut s, "x", Mode::Peek),
        [("a".into(), None), ("b".into(), None), ("c".into(), None)]
    );
    s.sink("a", day(0));
    s.sink("b/x", day(1));
    s.sink("a/x", day(2));
    for n in 0..4092 {
        s.sink(&format!("gone-{n}/x"), day(0));
    }
    assert_eq!(order(&mut s, "x", Mode::Advance), expected);
    s.sink("another", day(50));
    assert_eq!(s.sunk.len(), 5);
    assert_eq!(order(&mut s, "x", Mode::Advance), expected);
    assert_eq!(
        order(&mut s, "y", Mode::Advance)[2],
        ("a".into(), Some(day(0)))
    );
}
