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
    let plan = |s: &mut Scheduler, model: &str| {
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
                mode: Mode::Advance,
                rests: &RestTable::default(),
                defaults: &Defaults::default(),
                prices: None,
            },
        )
    };
    let order = |s: &mut Scheduler, model| {
        plan(s, model)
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
    assert_eq!(order(&mut s, "x"), expected);
    s.sink("new", day(50));
    assert_eq!(s.sunk.len(), 4);
    assert_eq!(order(&mut s, "x"), expected);
    assert_eq!(order(&mut s, "y")[2], ("a".into(), Some(day(0))));
}
