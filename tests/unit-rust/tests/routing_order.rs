use jiff::Timestamp;
use moepie_core::{
    pricing::Rates,
    routes::{
        Mode::*,
        Samples, Scheduler, Seat, Speed,
        Strategy::{self, *},
        Timing,
    },
    usage::{Decode, Record},
};

fn at(seconds: i64) -> Timestamp {
    Timestamp::from_second(seconds).unwrap()
}
fn seats(n: usize) -> Vec<Seat> {
    (0..n)
        .map(|i| Seat {
            key: i.to_string(),
            ..Default::default()
        })
        .collect()
}
fn order(strategy: Strategy, seats: &[Seat]) -> Vec<usize> {
    Scheduler::default()
        .order("p", strategy, seats, Advance)
        .indices
}

#[test]
fn builtins() {
    for (id, st) in [
        ("", Smart),
        ("order", Ordered),
        ("rotate", Rotate),
        ("usage", LeastUsed),
        ("pace", Pace),
        ("weight", Weighted),
        ("free", FreeFirst),
        ("fast", Fastest),
        ("cheap", Cheapest),
        ("drain", Drain),
    ] {
        assert_eq!(Strategy::builtin(id), Some(st));
        let exact = matches!(st, Ordered | Drain);
        assert_eq!(st.exact(), exact);
        assert_eq!(st.spent_share(), if exact { 100. } else { 98. });
        assert!(order(st, &[]).is_empty());
    }
    assert_eq!(Strategy::builtin("plug/x"), None);
    let mut s = Scheduler::default();
    s.rotation_off = true;
    let mut xs = seats(2);
    xs[1].free = true;
    xs[1].learns = true;
    assert_eq!(s.order("p", FreeFirst, &xs, Advance).indices, [0, 1]);
    assert_eq!(s.order("p", Smart, &xs, Advance).indices, [1, 0]);
}

#[test]
fn smart_windows() {
    let mut xs = seats(9);
    xs[0].used = 98.;
    xs[1].used = 90.;
    xs[2].learns = true;
    xs[3].soon = vec![Some(at(7200)), Some(at(3700))];
    xs[4].soon = vec![Some(at(10799)), Some(at(3600))];
    xs[4].lapse = Some(at(9000));
    xs[5].soon = vec![Some(at(7200)), None];
    xs[6].soon = vec![Some(at(90000)), Some(at(3599))];
    xs[6].unreached = 1;
    xs[7].used = 96.;
    assert_eq!(order(Smart, &xs), [2, 6, 4, 3, 5, 8, 1, 7, 0]);
    xs[6].unreached = usize::MAX;
    assert_eq!(order(Smart, &xs), [2, 4, 3, 5, 6, 8, 1, 7, 0]);
    xs[4].lapse = None;
    assert_eq!(&order(Smart, &xs)[..3], [2, 3, 4]);
}

#[test]
fn usage_and_pace() {
    let mut xs = seats(8);
    for (i, (u, p, t)) in [
        (20., 100., 30.),
        (30., 90., 10.),
        (0., 89., 1.),
        (98., 1., 0.),
        (100., 0., 0.),
        (90., 5., 7.),
        (90., 5., 6.),
        (0., 0., 45.),
    ]
    .into_iter()
    .enumerate()
    {
        xs[i].used = u;
        xs[i].pace = p;
        xs[i].tokens = t;
    }
    xs[4].credits = true;
    xs[7].learns = true;
    assert_eq!(order(Pace, &xs), [7, 1, 0, 2, 6, 5, 4, 3]);
    assert_eq!(order(LeastUsed, &xs), [2, 7, 0, 1, 6, 5, 4, 3]);
    assert_eq!(order(Smart, &xs), [7, 0, 1, 2, 5, 6, 4, 3]);
    assert_eq!(order(Ordered, &xs), [0, 1, 2, 3, 4, 5, 6, 7]);
}

#[test]
fn wallets() {
    let mut xs = seats(6);
    for (i, (kind, left)) in [
        ("a/$", 1.),
        ("b/$", 1.),
        ("a/pts", 999.),
        ("b/$", 3.),
        ("a/$", 2.),
    ]
    .into_iter()
    .enumerate()
    {
        xs[i + 1].wallet = Some((kind.into(), left));
    }
    for st in [Smart, LeastUsed, Pace] {
        assert_eq!(order(st, &xs), [5, 4, 3, 2, 1, 0]);
    }
    xs[3].tokens = -1.;
    assert_eq!(order(LeastUsed, &xs), [3, 5, 4, 2, 1, 0]);
    xs[5].used = 100.;
    assert_eq!(order(Smart, &xs), [4, 3, 2, 1, 0, 5]);
}

#[test]
fn free_and_price() {
    let mut xs = seats(8);
    for (i, c, cache) in [
        (1, 10., 4.),
        (2, 10.000009, 3.),
        (4, 1., 0.),
        (5, 0., 0.),
        (6, 1.0000001, 0.),
        (7, 1., 2.),
    ] {
        xs[i].price = Some(Rates {
            input: c,
            cache_read: cache,
            ..Default::default()
        });
    }
    xs[3].free = true;
    xs[3].used = 100.;
    xs[5].free = true;
    assert_eq!(order(FreeFirst, &xs), [3, 5, 0, 1, 2, 4, 6, 7]);
    assert_eq!(order(Cheapest, &xs), [5, 4, 6, 7, 2, 1, 0, 3]);
}

#[test]
fn turns_and_peek() {
    for st in [Rotate, Weighted, Fastest, Drain] {
        let mut s = Scheduler::default();
        let mut xs = seats(3);
        xs[2].weight = 3;
        for n in 0..20 {
            let first = s.order("p", st, &xs, Peek).indices;
            for _ in 0..4 {
                assert_eq!(s.order("p", st, &xs, Peek).indices, first);
            }
            assert_eq!(s.order("p", st, &xs, Advance).indices, first);
            if st == Rotate {
                assert_eq!(first, [n % 3, (n + 1) % 3, (n + 2) % 3]);
            }
            if st == Drain {
                xs[0].spent = true;
                assert_eq!(s.order("p", st, &xs, Peek).indices[0], 1);
                xs[0].spent = false;
                assert_eq!(first[0], 0);
            }
        }
        let fresh = s.order("other", st, &xs, Advance).indices;
        s.forget(&["p"]);
        assert_eq!(s.order("p", st, &xs, Advance).indices, fresh);
        s.forget(&[]);
        assert_eq!(s.order("other", st, &xs, Advance).indices, fresh);
    }
}

#[test]
fn drain() {
    let mut xs = seats(3);
    let mut s = Scheduler::default();
    let next = |s: &mut Scheduler, xs: &[Seat]| s.order("p", Drain, xs, Advance).indices;
    xs[0].known = true;
    xs[0].used = 98.;
    xs[0].resting = true;
    assert_eq!(next(&mut s, &xs), [0, 1, 2]);
    xs[0].used = 100.;
    assert_eq!(next(&mut s, &xs), [1, 2, 0]);
    xs[0].used = 0.;
    assert_eq!(next(&mut s, &xs), [1, 2, 0]);
    s.drained("1");
    assert_eq!(next(&mut s, &xs), [2, 0, 1]);
    for x in &mut xs {
        x.spent = true;
    }
    assert_eq!(next(&mut s, &xs), [2, 0, 1]);
    xs[0].spent = false;
    assert_eq!(next(&mut s, &xs), [0, 1, 2]);
    xs[2].spent = false;
    assert_eq!(next(&mut s, &xs[1..]), [1, 0]);
}

#[test]
fn weighted_keys() {
    let mut s = Scheduler::default();
    let mut xs = seats(3);
    xs[0].weight = 3;
    xs[2].weight = 4;
    for (n, rest, keep, want) in [
        (400, false, false, [150, 50, 200]),
        (100, true, false, [75, 25, 0]),
        (80, false, true, [30, 10, 40]),
    ] {
        xs[2].resting = rest;
        let mut counts = [0; 3];
        for i in 0..n {
            let idx = s.order("p", Weighted, &xs, Advance).indices;
            assert!(idx[1] < idx[2]);
            let mut first = idx[0];
            if keep && i % 8 == 0 {
                s.move_round("p", &xs[first].key, "1");
                first = 1;
            }
            counts[first] += 1;
            if !rest && !keep && (i + 1) % 8 == 0 {
                assert_eq!(counts, [3 * (i + 1) / 8, (i + 1) / 8, (i + 1) / 2]);
            }
        }
        assert_eq!(counts, want);
    }
    for x in &mut xs {
        x.resting = true;
    }
    assert_eq!(s.order("p", Weighted, &xs, Advance).indices, [0, 1, 2]);
}

#[test]
fn fast_bands() {
    let mut xs = seats(9);
    for (i, (ttft_ms, tps)) in [
        (2500., 1000.),
        (1000., 0.),
        (3000., 100.),
        (3000., 50.),
        (410., 100.),
        (0., 0.),
        (100., 0.),
        (120., 0.),
        (0., 0.),
    ]
    .into_iter()
    .enumerate()
    {
        xs[i].speed = Speed { ttft_ms, tps };
    }
    xs[6].resting = true;
    xs[7].used = 98.;
    assert_eq!(order(Fastest, &xs), [4, 0, 1, 2, 3, 5, 8, 6, 7]);
    xs[0].speed = Speed {
        ttft_ms: 1100.,
        tps: 0.,
    };
    assert_eq!(order(Fastest, &xs[..2]), [0, 1]);
    xs[0].speed.ttft_ms = 1101.;
    assert_eq!(order(Fastest, &xs[..2]), [1, 0]);
    assert_eq!(
        Speed {
            ttft_ms: 500.,
            tps: 20.
        }
        .estimate_ms(0.),
        10500.
    );
}

#[test]
fn probe_turns() {
    for measured in [true, false] {
        let mut xs = seats(4);
        xs[3].resting = true;
        if measured {
            xs[0].speed.ttft_ms = 500.;
        }
        let mut s = Scheduler::default();
        for _ in 0..15 {
            let o = s.order("p", Fastest, &xs, Advance);
            assert_eq!(o.probe, Some(false));
            s.probe_kept("p", false);
        }
        for n in 1..=20 {
            let o = s.order("p", Fastest, &xs, Advance);
            assert_eq!(o.probe, Some(n % 5 == 0));
            if n % 5 == 0 {
                assert_eq!(o.indices[0], if n % 10 == 0 { 2 } else { 1 });
                s.probe_kept("p", true);
                assert_eq!(s.order("p", Fastest, &xs, Advance).indices, o.indices);
            } else {
                assert_eq!(o.indices[0], 0);
            }
        }
        for _ in 0..4 {
            for id in ["other", "p"] {
                assert_eq!(s.order(id, Fastest, &xs, Advance).probe, Some(false));
            }
        }
        s.forget(&["p"]);
        assert_eq!(s.order("p", Fastest, &xs, Advance).probe, Some(false));
        assert_eq!(s.order("other", Fastest, &xs, Advance).probe, Some(true));
        assert_eq!(s.order("p", Fastest, &xs[..1], Advance).probe, None);
    }
}

#[test]
fn usage_clock_rollback() {
    let mut s = Samples::default();
    s.served("a", 1000, at(7200));
    assert_eq!(s.tokens("a", at(0)), 1000.);
    s.served("a", 1, at(0));
    assert_eq!(s.tokens("a", at(-4_000_000)), 1001.);
    assert_eq!(s.tokens("a", at(3600)), 500.5);
}

#[test]
fn speed_samples() {
    let mut s = Samples::default();
    s.note(
        "a",
        "m",
        Timing {
            ttft_ms: 1000,
            decode: Some(Decode {
                tokens: 100,
                ms: 1000,
            }),
        },
        at(0),
    );
    s.note(
        "a",
        "m",
        Timing {
            ttft_ms: 4000,
            decode: None,
        },
        at(1200),
    );
    s.note(
        "a",
        "m",
        Timing {
            ttft_ms: 0,
            decode: Some(Decode { tokens: 5, ms: 1 }),
        },
        at(1300),
    );
    assert_eq!(
        s.speed("a", "m", at(3600)),
        Speed {
            ttft_ms: 3000.,
            tps: 100.
        }
    );
    assert_eq!(
        s.speed("a", "m", at(3601)),
        Speed {
            ttft_ms: 3000.,
            tps: 0.
        }
    );
    assert_eq!(s.speed("a", "other", at(1200)), Speed::default());
    assert_eq!(s.speed("a", "m", at(4801)), Speed::default());
    let call = Record {
        time: at(1).to_string(),
        ttft_ms: 100,
        output: 90,
        ms: 1100,
        ..Default::default()
    }
    .recorded()
    .unwrap();
    s.completed("b", "m", &call, at(2));
    assert_eq!(s.speed("b", "m", at(2)).tps, 90.);
    s.served("a", 8, at(0));
    s.served("a", 0, at(3600));
    assert_eq!(s.tokens("a", at(7200)), 2.5);
}
