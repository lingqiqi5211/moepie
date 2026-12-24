use jiff::{Timestamp, tz::TimeZone};
use moepie_core::{
    budget::{Account, Denied, Estimate, Limit, Limiter, Limits, Period, Scope, Status, Target},
    pricing::{Price, PriceLookup, Rates},
    usage::{Error, Filter, Ledger, Record, SqliteLedger, UsageView},
};
use moepie_unit_tests::{TestSandbox, role};
use rusqlite::Connection;
use std::{
    path::Path,
    sync::{
        Arc, Barrier,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

const Z: TimeZone = TimeZone::UTC;
fn at() -> Timestamp {
    "2026-06-01T11:00:00Z".parse().unwrap()
}
fn record() -> Record {
    Record {
        provider: "p".into(),
        model: "m".into(),
        caller_key_id: "k".into(),
        caller_issuer_id: "root".into(),
        input: 100,
        status: 200,
        ..Record::start(at(), &Z)
    }
}
fn load(db: &SqliteLedger, rs: impl IntoIterator<Item = Record>) {
    for r in rs {
        db.try_append(r.recorded().unwrap()).unwrap();
    }
    db.flush().unwrap();
}
fn key(limits: &Limits) -> Account<'_> {
    Account {
        scope: Scope::Key,
        id: "k",
        limits,
    }
}
fn provider(limits: &Limits) -> Account<'_> {
    Account {
        scope: Scope::Provider,
        id: "p",
        limits,
    }
}
fn estimate() -> Estimate<'static> {
    Estimate {
        body_bytes: 400,
        model: "p/m",
        ..Default::default()
    }
}
fn cap(tokens: i64, cost: f64) -> Limit {
    Limit {
        tokens,
        cost,
        ..Default::default()
    }
}
fn status(gate: &Limiter<'_>, a: Account<'_>) -> Status {
    gate.status(a, at(), &Z).unwrap()[0]
}
struct Prices(f64, AtomicUsize);
impl PriceLookup for Prices {
    fn price(&self, p: &str, m: &str, t: Timestamp) -> Option<Price> {
        self.1.fetch_add(1, Ordering::Relaxed);
        if (p, m) != ("p", "m") {
            return None;
        }
        let input = self.0
            * if (10..14).contains(&Z.to_datetime(t).hour()) {
                3.
            } else {
                1.
            };
        Some(Price {
            base: Rates {
                input,
                output: input,
                ..Default::default()
            },
            ..Default::default()
        })
    }
}
fn prices(db: &SqliteLedger, amount: f64) -> Arc<Prices> {
    let p = Arc::new(Prices(amount, AtomicUsize::new(0)));
    db.set_view(UsageView {
        prices: p.clone(),
        ..Default::default()
    })
    .unwrap();
    p
}

#[test]
fn coincident_windows_share_holds_and_report_the_last_exhausted_reset() {
    let h = TestSandbox::new();
    let db = SqliteLedger::open(h.home()).unwrap();
    let gate = Limiter::new(&db).unwrap();
    let mut limits = Limits::new([
        cap(100, 0.),
        Limit {
            period: Period::Week,
            ..cap(90, 0.)
        },
        Limit {
            period: Period::Month,
            ..cap(120, 0.)
        },
    ])
    .unwrap();
    let mut res = gate
        .reserve(Ok(&[key(&limits)]), estimate(), at(), &Z)
        .unwrap();
    let all = gate.status(key(&limits), at(), &Z).unwrap();
    assert!(
        all.iter()
            .all(|s| s.in_flight == 1 && s.reserved == 100 && !s.spent())
    );
    let Err(Denied::Exhausted { status: s, .. }) =
        gate.reserve(Ok(&[key(&limits)]), estimate(), at(), &Z)
    else {
        panic!()
    };
    assert_eq!(s.limit.period, Period::Week);
    assert_eq!(s.retry_after(at()), (7 * 24 - 11) * 3600);
    let next = "2026-06-02T00:00Z".parse().unwrap();
    let tomorrow = gate.status(key(&limits), next, &Z).unwrap();
    assert_eq!((tomorrow[0].reserved, tomorrow[1].reserved), (0, 100));
    let call = Record {
        input: 120,
        ..record()
    }
    .recorded()
    .unwrap();
    res.settle(&call, None).unwrap();
    assert!(res.settle(&call, None).is_err());
    let all = gate.status(key(&limits), at(), &Z).unwrap();
    assert_eq!(Status::binding(&all).unwrap().limit.period, Period::Month);
    assert_eq!(all[0].tokens_left(), 0);
    assert_eq!(all[0].calls, 1);
    assert_eq!(all[0].unpriced, 1);
    let now = Timestamp::from_nanosecond(at().as_nanosecond() + 1).unwrap();
    limits.reset(Some(0), now).unwrap();
    let all = gate.status(key(&limits), now, &Z).unwrap();
    assert_eq!((all[0].tokens, all[1].tokens), (0, 120));
}

#[test]
fn late_settlement_and_release_leave_the_next_windows_hold_intact() {
    let h = TestSandbox::new();
    let db = SqliteLedger::open(h.home()).unwrap();
    let gate = Limiter::new(&db).unwrap();
    prices(&db, 10_000.);
    let zone = TimeZone::fixed(jiff::tz::Offset::constant(8));
    let start: Timestamp = "2026-10-04T00:00+08:00".parse().unwrap();
    for period in [
        Period::Day,
        Period::Week,
        Period::Month,
        Period::Days,
        Period::Hours,
    ] {
        for cap in [cap(100, 0.), cap(0, 1.)] {
            for settle in [true, false] {
                let limit = Limit {
                    period,
                    days: 3,
                    hours: 5,
                    since: matches!(period, Period::Hours | Period::Days).then_some(start),
                    ..cap
                };
                let limits = Limits::new([limit]).unwrap();
                let id = format!("{period:?}-{}-{settle}", cap.tokens);
                let a = Account {
                    id: &id,
                    ..key(&limits)
                };
                let after = limit.window(start, &zone).unwrap().reset;
                let before = after.checked_sub(Duration::from_secs(1)).unwrap();
                let reserve = |t| gate.reserve(Ok(&[a]), estimate(), t, &zone);
                let check = |n| {
                    let s = gate.status(a, after, &zone).unwrap()[0];
                    assert_eq!(
                        (s.in_flight, s.reserved, s.reserved_cost),
                        (n, n * 100, n as f64 * cap.cost)
                    );
                    assert_eq!((s.calls, s.tokens, s.cost), (0, 0, 0.));
                };
                let mut old = reserve(before).unwrap();
                assert!(matches!(reserve(before), Err(Denied::Exhausted { .. })));
                check(0);
                let current = reserve(after).unwrap();
                check(1);
                assert!(matches!(reserve(before), Err(Denied::Exhausted { .. })));
                if settle {
                    let call = Record {
                        time: before.to_string(),
                        caller_key_id: id.clone(),
                        ..record()
                    }
                    .recorded()
                    .unwrap();
                    old.settle(&call, None).unwrap();
                } else {
                    old.release().unwrap();
                }
                check(1);
                assert!(matches!(reserve(after), Err(Denied::Exhausted { .. })));
                drop(current);
                check(0);
                drop(reserve(after).unwrap());
            }
        }
    }
}

#[test]
fn spend_uses_uncleared_raw_calls_original_prices_and_only_new_ids() {
    let home = TestSandbox::new();
    let db = SqliteLedger::open(home.home()).unwrap();
    let peer = SqliteLedger::open(home.home()).unwrap();
    let gate = Limiter::new(&db).unwrap();
    let p = prices(&db, 1000.);
    let limits = Limits::new([
        cap(170, 1.),
        Limit {
            period: Period::Week,
            cache_reads: true,
            ..cap(210, 1.)
        },
    ])
    .unwrap();
    load(
        &db,
        [
            Record {
                output: 10,
                cache_read: 40,
                cache_write: 30,
                status: 500,
                ..record()
            },
            Record {
                time: "2026-06-01T15:00:00Z".into(),
                input: 30,
                handed_on: true,
                ..record()
            },
            Record {
                rejected: true,
                ..record()
            },
            Record {
                computer: "peer".into(),
                ..record()
            },
            Record {
                source: "reported".into(),
                ..record()
            },
            Record {
                source: "probe".into(),
                ..record()
            },
            Record {
                source: "mcp".into(),
                ..record()
            },
            Record {
                source: "search".into(),
                ..record()
            },
        ],
    );
    db.clear_usage("", "", "2026-06-01T20:00Z".parse().unwrap())
        .unwrap();
    assert_eq!(db.totals(&Filter::default()).unwrap().requests, 0);
    let all = gate.status(key(&limits), at(), &Z).unwrap();
    assert_eq!((all[0].tokens, all[1].tokens, all[0].calls), (170, 210, 2));
    assert!((all[0].cost - 0.36).abs() < 1e-9);
    assert_eq!(p.1.load(Ordering::Relaxed), 2);
    let root = Account {
        id: "root",
        ..key(&limits)
    };
    assert_eq!(status(&gate, root).tokens, 170);
    let pl = Limits::new([cap(0, 0.35)]).unwrap();
    let st = status(&gate, provider(&pl));
    assert!(st.spent());
    assert_eq!(st.calls, 1);
    p.1.store(0, Ordering::Relaxed);
    load(
        &peer,
        [Record {
            input: 5,
            model: "unknown".into(),
            time: "2026-06-01T00:00:00Z".into(),
            ..record()
        }],
    );
    let changed = status(&gate, key(&limits));
    assert_eq!((changed.tokens, changed.unpriced), (175, 1));
    assert_eq!(p.1.load(Ordering::Relaxed), 1);
    prices(&db, 2000.);
    assert!((status(&gate, key(&limits)).cost - 0.72).abs() < 1e-9);
    assert!(matches!(
        gate.reserve(Ok(&[key(&limits)]), estimate(), at(), &Z),
        Err(Denied::Exhausted { .. })
    ));
}

#[test]
fn negative_amounts_remain_in_history_without_refunding_or_blocking_a_budget() {
    let home = TestSandbox::new();
    let db = SqliteLedger::open(home.home()).unwrap();
    let gate = Limiter::new(&db).unwrap();
    let limits = Limits::new([cap(0, 1.)]).unwrap();
    let billed = |cost| Record {
        cost: Some(cost),
        ..record()
    };
    load(&db, [billed(0.75), billed(-5.)]);
    assert_eq!(db.request(2).unwrap().unwrap().record.cost, Some(-5.));
    assert_eq!(db.totals(&Filter::default()).unwrap().cost_usd, Some(-4.25));
    for account in [key(&limits), provider(&limits)] {
        let s = status(&gate, account);
        assert_eq!((s.tokens, s.calls, s.cost, s.unpriced), (200, 2, 0.75, 0));
        drop(gate.reserve(Ok(&[account]), estimate(), at(), &Z).unwrap());
    }
    load(&db, [billed(0.25)]);
    for account in [key(&limits), provider(&limits)] {
        assert!(matches!(
            gate.reserve(Ok(&[account]), estimate(), at(), &Z),
            Err(Denied::Exhausted { .. })
        ));
    }
}

#[test]
fn first_spend_read_counts_a_self_issued_key_only_once() {
    let home = TestSandbox::new();
    let db = SqliteLedger::open(home.home()).unwrap();
    load(
        &db,
        [Record {
            caller_issuer_id: "k".into(),
            cost: Some(0.25),
            ..record()
        }],
    );
    // A fresh limiter reads both identity indexes before it has a cached tail.
    let gate = Limiter::new(&db).unwrap();
    let limits = Limits::new([cap(150, 0.5)]).unwrap();
    let s = status(&gate, key(&limits));
    assert_eq!((s.calls, s.tokens, s.cost), (1, 100, 0.25));
    assert!(!s.spent());
}

#[test]
fn settlement_rejects_a_missing_hold_without_writing_the_call() {
    let home = TestSandbox::new();
    let db = SqliteLedger::open(home.home()).unwrap();
    let gate = Limiter::new(&db).unwrap();
    let limits = Limits::new([cap(100, 0.)]).unwrap();
    let mut hold = gate
        .reserve(Ok(&[key(&limits)]), estimate(), at(), &Z)
        .unwrap();
    let raw = Connection::open(db.database_path()).unwrap();
    assert_eq!(raw.execute("DELETE FROM usage_holds", []).unwrap(), 1);
    let result = hold.settle(&record().recorded().unwrap(), None);
    assert!(matches!(
        result,
        Err(Error::Invalid("incomplete reservation"))
    ));
    assert_eq!(
        raw.query_row("SELECT count(*) FROM calls", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn dropping_a_failed_settlement_keeps_the_budget_reserved() {
    let home = TestSandbox::new();
    let db = SqliteLedger::open(home.home()).unwrap();
    let gate = Limiter::new(&db).unwrap();
    let limits = Limits::new([cap(100, 0.)]).unwrap();
    let a = key(&limits);
    let mut hold = gate.reserve(Ok(&[a]), estimate(), at(), &Z).unwrap();
    let raw = Connection::open(db.database_path()).unwrap();
    raw.execute_batch(
        "CREATE TRIGGER fail BEFORE INSERT ON calls BEGIN SELECT RAISE(ABORT,'busy'); END",
    )
    .unwrap();
    assert!(hold.settle(&record().recorded().unwrap(), None).is_err());
    raw.execute_batch("DROP TRIGGER fail").unwrap();
    drop(hold);
    let s = status(&gate, a);
    assert_eq!((s.calls, s.in_flight, s.reserved), (0, 1, 100));
    assert!(matches!(
        gate.reserve(Ok(&[a]), estimate(), at(), &Z),
        Err(Denied::Exhausted { .. })
    ));
}

#[test]
fn issuer_rejection_rolls_back_child_and_cost_holds_settle_atomically() {
    let home = TestSandbox::new();
    let db = SqliteLedger::open(home.home()).unwrap();
    let gate = Limiter::new(&db).unwrap();
    prices(&db, 1000.);
    let own = Limits::new([cap(0, 1.)]).unwrap();
    let parent = Limits::new([cap(100, 0.)]).unwrap();
    let root = Account {
        id: "root",
        ..key(&parent)
    };
    let mut child = gate
        .reserve(Ok(&[key(&own), root]), estimate(), at(), &Z)
        .unwrap();
    assert_eq!(status(&gate, key(&own)).reserved_cost, 0.3);
    assert!(
        matches!(gate.reserve(Ok(&[key(&own),root]),estimate(),at(),&Z),Err(Denied::Exhausted{id,..}) if id=="root")
    );
    assert_eq!(status(&gate, key(&own)).in_flight, 1);
    let mut upstream = gate
        .reserve(Ok(&[provider(&own)]), estimate(), at(), &Z)
        .unwrap();
    let call = Record {
        output: 100,
        ..record()
    }
    .recorded()
    .unwrap();
    let raw = Connection::open(db.database_path()).unwrap();
    raw.execute_batch(
        "CREATE TRIGGER fail BEFORE INSERT ON calls BEGIN SELECT RAISE(ABORT,'busy'); END",
    )
    .unwrap();
    assert!(child.settle(&call, Some(&mut upstream)).is_err());
    assert_eq!(status(&gate, provider(&own)).in_flight, 1);
    raw.execute_batch("DROP TRIGGER fail").unwrap();
    child.settle(&call, Some(&mut upstream)).unwrap();
    for a in [key(&own), provider(&own), root] {
        let st = status(&gate, a);
        assert_eq!((st.calls, st.cost, st.in_flight), (1, 0.6, 0));
    }
    let mut next = gate
        .reserve(Ok(&[key(&own)]), estimate(), at(), &Z)
        .unwrap();
    let held = status(&gate, key(&own));
    assert_eq!((held.reserved, held.reserved_cost), (200, 0.6));
    assert!(held.held() && !held.spent());
    assert!(
        gate.reserve(Ok(&[key(&own)]), estimate(), at(), &Z)
            .is_err()
    );
    next.release().unwrap();
    next.release().unwrap();
    assert_eq!(status(&gate, key(&own)).in_flight, 0);
}

#[test]
fn abandoned_holds_retry_on_status_and_reserve_even_if_admission_rolls_back() {
    let h = TestSandbox::new();
    let db = SqliteLedger::open(h.home()).unwrap();
    let gate = Limiter::new(&db).unwrap();
    let raw = Connection::open(db.database_path()).unwrap();
    let caps = Limits::new([cap(200, 0.)]).unwrap();
    let a = key(&caps);
    let reserve = || gate.reserve(Ok(&[a]), estimate(), at(), &Z);
    let live = reserve().unwrap();
    let cancel = || {
        let hold = reserve().unwrap();
        raw.execute_batch("CREATE TRIGGER blocked BEFORE DELETE ON usage_holds BEGIN SELECT RAISE(ABORT,'busy'); END").unwrap();
        drop(hold);
        assert!(gate.status(a, at(), &Z).is_err());
        assert!(matches!(reserve(), Err(Denied::Unavailable(_))));
        raw.execute_batch("DROP TRIGGER blocked").unwrap();
    };
    cancel();
    assert_eq!(status(&gate, a).reserved, 100);
    cancel();
    let tighter = Limits::new([cap(100, 0.)]).unwrap();
    let Err(Denied::Exhausted { status: held, .. }) =
        gate.reserve(Ok(&[key(&tighter)]), estimate(), at(), &Z)
    else {
        panic!()
    };
    assert_eq!(held.reserved, 100);
    let new = reserve().unwrap();
    assert_eq!(status(&gate, a).reserved, 200);
    drop((new, live));
    assert_eq!(status(&gate, a).in_flight, 0);
}

#[test]
fn key_bursts_stop_at_the_held_amount_for_bare_and_qualified_names() {
    let home = TestSandbox::new();
    let db = SqliteLedger::open(home.home()).unwrap();
    let gate = Limiter::new(&db).unwrap();
    prices(&db, 1000.);
    let now = "2026-06-01T15:00Z".parse().unwrap();
    let target = [Target {
        provider: "p",
        models: &["m"],
    }];
    for (model, bytes, n, limit, expected) in [
        ("m", 400_000, 32, cap(0, 1.), 1),
        ("m", 600, 32, cap(0, 1.), 7),
        ("p/m", 600, 32, cap(0, 1.), 7),
        ("p/m", 1160, 10, cap(700, 0.), 3),
    ] {
        let limits = Limits::new([limit]).unwrap();
        let a = key(&limits);
        let body = Estimate {
            model,
            body_bytes: bytes,
            targets: if model == "m" { &target } else { &[] },
            ..Default::default()
        };
        let start = Barrier::new(n);
        thread::scope(|scope| {
            let jobs: Vec<_> = (0..n)
                .map(|_| {
                    scope.spawn(|| {
                        start.wait();
                        gate.reserve(Ok(&[a]), body, now, &Z)
                    })
                })
                .collect();
            let holds: Vec<_> = jobs
                .into_iter()
                .filter_map(|t| match t.join().unwrap() {
                    Ok(hold) => Some(hold),
                    Err(Denied::Exhausted { .. }) => None,
                    Err(e) => panic!("{e}"),
                })
                .collect();
            assert_eq!(holds.len(), expected);
            assert!(gate.status(a, now, &Z).unwrap()[0].held());
        });
        let s = gate.status(a, now, &Z).unwrap()[0];
        assert_eq!((s.in_flight, s.reserved, s.reserved_cost), (0, 0, 0.));
    }
}

#[test]
fn providers_reject_token_caps_and_manual_anchors_before_admission() {
    let home = TestSandbox::new();
    let db = SqliteLedger::open(home.home()).unwrap();
    let gate = Limiter::new(&db).unwrap();
    for limit in [
        cap(1, 0.),
        cap(1, 1.),
        Limit {
            since: Some(at()),
            ..cap(0, 1.)
        },
    ] {
        let caps = Limits::new([limit]).unwrap();
        let a = provider(&caps);
        assert!(matches!(gate.status(a, at(), &Z), Err(Error::Invalid(_))));
        assert!(matches!(
            gate.reserve(Ok(&[key(&caps), a]), estimate(), at(), &Z),
            Err(Denied::Unavailable(Error::Invalid(_)))
        ));
        assert_eq!(status(&gate, key(&caps)).in_flight, 0);
    }
}

#[test]
fn parallel_provider_attempts_use_mean_cost_and_never_leak_reservations() {
    let home = TestSandbox::new();
    let db = SqliteLedger::open(home.home()).unwrap();
    let gate = Limiter::new(&db).unwrap();
    load(
        &db,
        [Record {
            cost: Some(0.000301),
            ..record()
        }],
    );
    let caps = Limits::new([
        cap(0, 0.002),
        Limit {
            period: Period::Month,
            ..cap(0, 1.)
        },
    ])
    .unwrap();
    let a = provider(&caps);
    let barrier = Barrier::new(20);
    thread::scope(|scope| {
        let jobs: Vec<_> = (0..20)
            .map(|_| {
                scope.spawn(|| {
                    let r = gate.reserve(Ok(&[a]), Estimate::default(), at(), &Z);
                    barrier.wait();
                    match r {
                        Ok(mut h) => {
                            h.settle(
                                &Record {
                                    cost: Some(0.000301),
                                    ..record()
                                }
                                .recorded()
                                .unwrap(),
                                None,
                            )
                            .unwrap();
                            1
                        }
                        Err(Denied::Exhausted { .. }) => 0,
                        Err(e) => panic!("{e}"),
                    }
                })
            })
            .collect();
        assert_eq!(jobs.into_iter().map(|j| j.join().unwrap()).sum::<i32>(), 6);
    });
    let st = status(&gate, a);
    assert_eq!((st.in_flight, st.calls), (0, 7));
    assert!(st.spent());
    assert!(st.cost <= 0.002301);
    assert!(
        gate.reserve(
            Ok(&[a]),
            estimate(),
            "2026-06-02T01:00Z".parse().unwrap(),
            &Z
        )
        .is_ok()
    );
}

#[test]
fn unreadable_policy_or_database_never_falls_back_to_unlimited() {
    let home = TestSandbox::new();
    let db = SqliteLedger::open(home.home()).unwrap();
    let gate = Limiter::new(&db).unwrap();
    let limits = Limits::new([cap(1000, 0.)]).unwrap();
    let a = key(&limits);
    assert_eq!(status(&gate, a).tokens, 0);
    for e in [
        Limits::read(Err(std::io::ErrorKind::PermissionDenied.into())).unwrap_err(),
        Limits::read(Ok(b"[bad")).unwrap_err(),
    ] {
        assert!(matches!(
            gate.reserve(Err(e), estimate(), at(), &Z),
            Err(Denied::Unavailable(_))
        ));
    }
    Connection::open(db.database_path())
        .unwrap()
        .execute_batch("ALTER TABLE calls RENAME TO unavailable")
        .unwrap();
    assert!(matches!(
        gate.reserve(Ok(&[a]), estimate(), at(), &Z),
        Err(Denied::Unavailable(Error::Database(_)))
    ));
    let provider_limit = Limits::new([cap(0, 1.)]).unwrap();
    assert!(matches!(
        gate.status(provider(&provider_limit), at(), &Z),
        Err(Error::Database(_))
    ));
    Connection::open(db.database_path())
        .unwrap()
        .execute_batch("ALTER TABLE unavailable RENAME TO calls")
        .unwrap();
    assert!(gate.reserve(Ok(&[a]), estimate(), at(), &Z).is_ok());
}

fn wait(path: &Path) {
    let start = Instant::now();
    while !path.exists() {
        assert!(start.elapsed() < Duration::from_secs(15));
        thread::sleep(Duration::from_millis(10));
    }
}
#[test]
fn helper_program() {
    let Some(role) = role() else {
        let home = TestSandbox::new();
        let db = SqliteLedger::open(home.home()).unwrap();
        let gate = Limiter::new(&db).unwrap();
        let caps = Limits::new([cap(0, 0.003)]).unwrap();
        let _r = gate
            .reserve(Ok(&[key(&caps)]), estimate(), at(), &Z)
            .unwrap();
        assert!(status(&gate, key(&caps)).held());
        return;
    };
    let (job, dir) = role.split_once(' ').unwrap();
    let dir = Path::new(dir);
    let db = SqliteLedger::open(dir).unwrap();
    let gate = Limiter::new(&db).unwrap();
    let caps = Limits::new([cap(200, 0.)]).unwrap();
    let mut r = gate
        .reserve(Ok(&[key(&caps)]), estimate(), at(), &Z)
        .unwrap();
    std::fs::write(dir.join(job), "ready").unwrap();
    wait(&dir.join("go"));
    r.settle(&record().recorded().unwrap(), None).unwrap();
}
#[test]
fn two_processes_reserve_then_settle_once_and_recover_after_restart() {
    let home = TestSandbox::new();
    let dir = home.path("shared");
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let caps = Limits::new([cap(200, 0.)]).unwrap();
    let a = key(&caps);
    {
        let db = SqliteLedger::open(&dir).unwrap();
        let gate = Limiter::new(&db).unwrap();
        let spawn = |id: &str| {
            home.helper(&format!("{id} {}", dir.display()))
                .spawn()
                .unwrap()
        };
        let mut dead = spawn("dead");
        wait(&dir.join("dead"));
        assert_eq!(status(&gate, a).reserved, 100);
        rt.block_on(dead.kill()).unwrap();
        rt.block_on(dead.wait()).unwrap();
        assert_eq!(status(&gate, a).reserved, 0);
        let children = [spawn("one"), spawn("two")];
        wait(&dir.join("one"));
        wait(&dir.join("two"));
        assert_eq!(status(&gate, a).reserved, 200);
        assert!(matches!(
            gate.reserve(Ok(&[a]), estimate(), at(), &Z),
            Err(Denied::Exhausted { .. })
        ));
        std::fs::write(dir.join("go"), "go").unwrap();
        for mut c in children {
            assert!(rt.block_on(c.wait()).unwrap().success());
        }
        assert_eq!(status(&gate, a).calls, 2);
    }
    let db = SqliteLedger::open(&dir).unwrap();
    let gate = Limiter::new(&db).unwrap();
    let spent = status(&gate, a);
    assert_eq!((spent.tokens, spent.in_flight, spent.calls), (200, 0, 2));
    assert!(spent.spent());
    assert_eq!(
        std::fs::read_to_string(dir.join("usage.jsonl"))
            .unwrap()
            .lines()
            .count(),
        2
    );
}
