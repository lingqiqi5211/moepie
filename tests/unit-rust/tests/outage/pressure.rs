use super::*;
const DAY: u64 = 86400;

fn flood(table: &mut RestTable, at: Timestamp) {
    let rest = one(404, "model not found").rest.unwrap();
    assert_eq!(rest.reason, Reason::Unserved);
    for i in 0..4097 {
        let model = format!("unknown-{i}");
        let t = Target {
            key: "other",
            model: &model,
            ..target()
        };
        let when = at + Duration::from_millis(i);
        table.record(
            decide(t, 404, "model not found", when, table).rest.unwrap(),
            when,
        );
    }
}

#[test]
fn short_rest_survives() {
    let mut table = RestTable::default();
    let r = one(529, "overloaded").rest.unwrap();
    table.record(r.clone(), now());
    flood(&mut table, now() + secs(1));
    assert_eq!(
        table.active(target(), now() + secs(20)).map(|p| p.until),
        Some(r.until)
    );
}

fn climb(table: &mut RestTable, status: u16, body: &str) -> Timestamp {
    let mut at = now();
    for i in 1..=4 {
        let r = decide(target(), status, body, at, table).rest.unwrap();
        assert_eq!(r.failures, i);
        table.record(r.clone(), at);
        at = r.until;
    }
    at
}

#[test]
fn backoff_survives() {
    let mut table = RestTable::default();
    let end = climb(&mut table, 503, "down");
    flood(&mut table, end - secs(470));
    let next = decide(target(), 503, "down", end, &table).rest.unwrap();
    assert_eq!((next.failures, next.until), (5, end + secs(600)));
}

#[test]
fn durable_rung_survives() {
    let tmp = tempfile::tempdir().unwrap();
    let mut table = RestTable::default();
    let at = climb(&mut table, 402, "out of credit") + secs(DAY);
    save(&mut table, tmp.path(), at);
    flood(&mut table, at);
    let t = Target {
        key: "second",
        ..target()
    };
    table.record(
        decide(t, 402, "out of credit", at, &table).rest.unwrap(),
        at,
    );
    save(&mut table, tmp.path(), at);
    let mut loaded = RestTable::default();
    loaded.load(tmp.path(), |_| true, at).unwrap();
    let next = decide(target(), 402, "out of credit", at, &loaded)
        .rest
        .unwrap();
    assert_eq!((next.failures, next.until), (5, at + secs(3 * DAY)));
}

#[test]
fn at_capacity_only_expired_slots_are_reused() {
    let at = now();
    let mut table = RestTable::default();
    let example = one(529, "overloaded").rest.unwrap();
    for n in 0..4097 {
        let mut r = example.clone();
        r.key = format!("p{n}/alpha");
        if n != 0 {
            r.until = at + secs(60);
        }
        table.record(r, at);
    }
    assert_eq!(
        table.get("p0/alpha", at).map(|r| r.until),
        Some(at + secs(30))
    );
    assert!(table.get("p4096/alpha", at).is_none());
    let mut new = example.clone();
    new.key = "new/alpha".into();
    new.until = at + secs(80);
    table.record(new, at + secs(30));
    assert_eq!(
        table.get("new/alpha", at + secs(30)).unwrap().until,
        at + secs(80)
    );
    assert!(table.get("p1/alpha", at + secs(30)).is_some());
    assert!(!table.needs_save());
}

#[test]
fn unknown_names_have_their_own_slots() {
    let mut table = RestTable::default();
    let at = now();
    flood(&mut table, at);
    assert_eq!(table.size(), 2048);
    assert!(table.get("other/unknown-1023", at).is_some());
    assert!(table.get("other/unknown-1024", at).is_none());
    table.record(one(503, "down").rest.unwrap(), at);
    let r = decide(target(), 503, "down", at + secs(60), &table)
        .rest
        .unwrap();
    assert_eq!(r.failures, 2);
    let unknown = Target {
        key: "other",
        model: "unknown-0",
        ..target()
    };
    let r = decide(unknown, 404, "model not found", at + secs(60), &table)
        .rest
        .unwrap();
    assert_eq!(r.failures, 2);
    table.record(r.clone(), at + secs(60));
    table.undo(&r);
    assert_eq!(
        decide(unknown, 404, "model not found", at + secs(60), &table)
            .rest
            .unwrap()
            .failures,
        2
    );
    table.success(unknown, at + secs(60));
    assert_eq!(
        decide(unknown, 404, "model not found", at + secs(60), &table)
            .rest
            .unwrap()
            .failures,
        1
    );
}

#[test]
fn full_failure_map_leaves_the_unknown_pool_available() {
    let mut table = RestTable::default();
    let at = now();
    // A 503 uses one account and one model counter. Fill all 4,096, then
    // carry on to 3,073 ordinary rests so a shared rest pool would also fill.
    for i in 0..3073 {
        let t = Target {
            key: &format!("p{i}"),
            ..target()
        };
        table.record(decide(t, 503, "down", at, &table).rest.unwrap(), at);
    }
    assert_eq!(table.size(), 3073 + 4096);
    flood(&mut table, at);
    assert!(table.get("other/unknown-1023", at + secs(5)).is_some());
    assert_eq!(table.size(), 3073 + 4096 + 2 * 1024);
    let t = Target {
        key: "other",
        model: "unknown-0",
        ..target()
    };
    let next = decide(t, 404, "model not found", at + secs(60), &table)
        .rest
        .unwrap();
    assert_eq!(next.failures, 2);
}

#[test]
fn retained_credit_expires_after_the_last_day() {
    let mut table = RestTable::default();
    let end = climb(&mut table, 402, "out of credit");
    let at = end + secs(35 * DAY);
    let tmp = tempfile::tempdir().unwrap();
    save(&mut table, tmp.path(), at);
    table.success(
        Target {
            key: "other",
            ..target()
        },
        at,
    );
    assert!(!table.needs_save());
    assert_eq!(
        decide(target(), 402, "out of credit", at, &table)
            .rest
            .unwrap()
            .failures,
        5
    );
    let later = at + Duration::from_nanos(1);
    table.success(
        Target {
            key: "other",
            ..target()
        },
        later,
    );
    assert!(table.needs_save());
    assert_eq!(
        decide(target(), 402, "out of credit", later, &table)
            .rest
            .unwrap()
            .failures,
        1
    );
}

#[test]
fn ladders_expire_without_a_sweep() {
    let copilot = Target {
        vendor: Vendor::Copilot,
        agent: "copilot",
        ..target()
    };
    for (t, body, delay) in [
        (target(), "out of credit", 1800),
        (copilot, "payment required", 900),
    ] {
        let mut table = RestTable::default();
        let mut at = now();
        for n in 1..=4 {
            let r = decide(t, 402, body, at, &table).rest.unwrap();
            assert_eq!(r.failures, n);
            let end = r.until;
            table.record(r, at);
            at = end;
        }
        let last = at + secs(35 * DAY);
        let old = decide(t, 402, body, last, &table).rest.unwrap();
        assert_eq!(old.failures, 5);
        assert!(!old.first);
        let later = last + Duration::from_nanos(1);
        let new = decide(t, 402, body, later, &table).rest.unwrap();
        assert_eq!((new.failures, new.until), (1, later + secs(delay)));
        assert_eq!(new.first, t.vendor != Vendor::Copilot);
        table.record(new, later);
        assert_eq!(table.active(t, later).unwrap().failures, 1);
    }
}

#[test]
fn counts_expire_without_a_sweep() {
    for (code, body) in [(503, "down"), (404, "model not found")] {
        let mut table = RestTable::default();
        let last = climb(&mut table, code, body) - secs(480) + secs(35 * DAY);
        let old = decide(target(), code, body, last, &table).rest.unwrap();
        assert_eq!((old.failures, old.until), (5, last + secs(600)));
        let later = last + Duration::from_nanos(1);
        let new = decide(target(), code, body, later, &table).rest.unwrap();
        assert_eq!((new.failures, new.until), (1, later + secs(60)));
        // The same boundary applies if another key triggers a sweep.
        table.lift("other", last);
        assert_eq!(
            decide(target(), code, body, last, &table)
                .rest
                .unwrap()
                .failures,
            5
        );
        table.lift("other", later);
        assert_eq!(table.size(), 1);
    }
}

#[test]
fn answers_free_their_slots_in_five_minutes() {
    let mut table = RestTable::default();
    for i in 0..4096 {
        table.success(
            Target {
                key: &format!("p{i}"),
                ..target()
            },
            now(),
        );
    }
    let at = now() + secs(300);
    table.success(target(), at - Duration::from_nanos(1));
    assert!(!table.answered_lately(target().key, at));
    assert_eq!(table.size(), 4096);
    table.success(target(), at);
    assert!(table.answered_lately(target().key, at));
    assert_eq!(table.size(), 1);
}

#[test]
fn slow_start_returns_its_own_decision() {
    let options = Options::default();
    for existing in [false, true] {
        let mut table = RestTable::default();
        let mut credit = one(402, "out of credit").rest.unwrap();
        let key = format!("{}/{}", target().key, target().model);
        for i in 0..4096 {
            credit.key = if existing && i == 0 {
                key.clone()
            } else {
                format!("p{i}")
            };
            table.record(credit.clone(), now());
        }
        assert!(table.slow_start(target(), now(), &options).is_none());
        let slow = table.slow_start(target(), now(), &options).unwrap();
        assert_eq!(
            (slow.reason, slow.failures, slow.until),
            (Reason::Slow, 2, now() + secs(60))
        );
        assert_eq!(slow.key, key);
        assert_eq!(
            table.get(&key, now()).map(|r| r.reason),
            existing.then_some(Reason::Credit)
        );
    }
}

#[test]
fn oversize_file_is_not_partially_loaded() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("rests.json");
    let entry = serde_json::json!({"until":now().to_string(),"status":402,"why":"credit","by":"credit","failures":4});
    let data: serde_json::Map<_, _> = (0..4097)
        .map(|i| (format!("k{i}"), entry.clone()))
        .collect();
    let bytes = serde_json::to_vec(&data).unwrap();
    std::fs::write(&path, &bytes).unwrap();
    let mut table = RestTable::default();
    assert_eq!(
        table.load(tmp.path(), |_| true, now()).unwrap_err().kind(),
        std::io::ErrorKind::InvalidData
    );
    assert_eq!(table.size(), 0);
    assert!(!table.needs_save());
    assert_eq!(std::fs::read(path).unwrap(), bytes);
    table.load(tmp.path(), |id| id != "k0", now()).unwrap();
    // A reload must not duplicate expiry entries or count known keys twice.
    table.load(tmp.path(), |id| id != "k0", now()).unwrap();
    assert_eq!(table.size(), 4096);
    table.record(one(429, "too many requests").rest.unwrap(), now());
    assert!(table.active(target(), now()).is_none());
    let t = Target {
        key: "k1",
        ..target()
    };
    let next = decide(t, 402, "out of credit", now(), &table).rest.unwrap();
    assert_eq!(next.failures, 5);
    table.record(next, now());
    assert_eq!(table.get("k1", now()).unwrap().failures, 5);
}

#[test]
fn staggered_runs_expire_at_their_own_deadlines() {
    let mut table = RestTable::default();
    let options = Options::default();
    let other = Target {
        key: "other",
        ..target()
    };
    for (t, offset) in [(target(), 0), (other, 10)] {
        assert!(
            table
                .slow_start(t, now() + secs(offset), &options)
                .is_none()
        );
    }
    table.success(target(), now() + secs(1800));
    assert_eq!(table.size(), 2);
    table.success(target(), now() + secs(1810));
    assert_eq!(table.size(), 1);
}

#[test]
fn rate_history_survives_an_unrelated_sweep() {
    let mut table = RestTable::default();
    let r = one(429, "too many requests").rest.unwrap();
    let at = r.until;
    table.record(r, now());
    table.success(
        Target {
            key: "other",
            ..target()
        },
        at,
    );
    assert_eq!(
        decide(target(), 429, "too many requests", at, &table)
            .rest
            .unwrap()
            .failures,
        2
    );
    table.success(
        Target {
            key: "other",
            ..target()
        },
        at + secs(1800),
    );
    assert_eq!(table.size(), 1);
}

#[test]
fn counters_follow_the_same_model_across_error_kinds() {
    for messages in [
        [(404, "model not found"), (503, "down")],
        [(503, "down"), (404, "model not found")],
    ] {
        let mut at = now();
        let mut table = RestTable::default();
        for (status, msg) in messages {
            let r = decide(target(), status, msg, at, &table).rest.unwrap();
            let until = r.until;
            table.record(r, at);
            at = until;
        }
        assert_eq!(table.size(), 3);
        assert_eq!(
            decide(target(), 404, "model not found", at, &table)
                .rest
                .unwrap()
                .failures,
            3
        );
    }
}

#[test]
fn stale_expiry_cannot_remove_a_replacement() {
    let mut table = RestTable::default();
    let first = one(529, "overloaded").rest.unwrap();
    let end = first.until;
    table.record(first.clone(), now());
    let mut later = first.clone();
    later.until = end + secs(60);
    table.record(later, now());
    table.success(
        Target {
            key: "other",
            ..target()
        },
        end,
    );
    assert_eq!(table.get(&first.key, end).unwrap().until, end + secs(60));
    let t = Target {
        agent: "claude",
        user: "Example",
        ..target()
    };
    let mut table = RestTable::default();
    let quota = decide(t, 429, "quota exceeded", now(), &table)
        .rest
        .unwrap();
    let end = quota.until;
    table.record(quota, now());
    table.narrow(t, end);
    let later = end + secs(35 * DAY);
    table.record(
        decide(t, 402, "out of credit", later, &table).rest.unwrap(),
        later,
    );
    table.success(
        Target {
            key: "other",
            ..target()
        },
        later + secs(1),
    );
    assert_eq!(
        table.get(t.key, later + secs(1)).unwrap().reason,
        Reason::Credit
    );
}

#[test]
fn expired_slow_starts_free_slots_immediately() {
    let mut table = RestTable::default();
    let opts = Options::default();
    for i in 0..4096 {
        let t = Target {
            model: &format!("slow-{i}"),
            ..target()
        };
        assert!(table.slow_start(t, now(), &opts).is_none());
    }
    let at = now() + secs(1800);
    assert!(table.slow_start(target(), at, &opts).is_none());
    assert_eq!(table.size(), 1);
    let next = table.slow_start(target(), at, &opts).unwrap();
    assert_eq!((next.failures, next.until), (2, at + secs(60)));
}

#[test]
fn transient_pressure_never_writes() {
    for damaged in [true, false] {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("rests.json");
        if damaged {
            std::fs::write(&path, b"{").unwrap();
        }
        let mut table = RestTable::default();
        table.load(tmp.path(), |_| true, now()).unwrap();
        flood(&mut table, now());
        save(&mut table, tmp.path(), now() + secs(5));
        assert_eq!(std::fs::read(&path).ok(), damaged.then(|| b"{".to_vec()));
        let later = now() + secs(36 * DAY);
        table.success(target(), later);
        save(&mut table, tmp.path(), later);
        assert_eq!(std::fs::read(path).ok(), damaged.then(|| b"{".to_vec()));
    }
}
