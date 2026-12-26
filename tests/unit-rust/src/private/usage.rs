use super::{Record, insert, open};

#[path = "../../../support/home.rs"]
#[allow(dead_code)]
mod home;

#[test]
fn budget_and_export_share_the_ledger_writer() {
    use crate::{
        budget::{Account, Estimate, Limit, Limiter, Limits, Scope},
        usage::SqliteLedger,
    };
    use jiff::{Timestamp, tz::TimeZone};
    use std::time::Duration;

    let home = home::TestSandbox::create();
    let db = SqliteLedger::open(home.home()).unwrap();
    let now: Timestamp = "2026-12-24T00:00:00Z".parse().unwrap();
    let limits = Limits::new([Limit {
        tokens: 50000,
        ..Default::default()
    }])
    .unwrap();
    let account = Account {
        scope: Scope::Key,
        id: "held",
        limits: &limits,
    };
    let call = Record {
        caller_key_id: account.id.into(),
        input: 11,
        status: 200,
        ..Record::start(now, &TimeZone::UTC)
    }
    .recorded()
    .unwrap();
    // An immediate SQLITE_BUSY makes even short collisions with our own
    // writer observable, without depending on the host's fsync latency.
    let limiter = Limiter::new(&db).unwrap().with_busy_timeout(Duration::ZERO);
    for _ in 0..48 {
        let mut ticket = limiter
            .reserve(Ok(&[account]), Estimate::default(), now, &TimeZone::UTC)
            .unwrap();
        ticket.settle(&call, None).unwrap();
    }
    db.flush().unwrap();
    let status = limiter.status(account, now, &TimeZone::UTC).unwrap()[0];
    assert_eq!(
        (status.calls, status.tokens, status.in_flight),
        (48, 528, 0)
    );
    assert_eq!(
        std::fs::read_to_string(home.home().join("usage.jsonl"))
            .unwrap()
            .lines()
            .count(),
        48
    );
    // A different writer is still subject to the configured SQLite timeout.
    let external = rusqlite::Connection::open(db.database_path()).unwrap();
    external.execute_batch("BEGIN IMMEDIATE").unwrap();
    assert!(matches!(
        limiter.status(account, now, &TimeZone::UTC),
        Err(super::Error::Retry(_))
    ));
    external.execute_batch("ROLLBACK").unwrap();
    drop(limiter);
    db.close().unwrap();
}

#[test]
fn sqlite_full_rolls_back_the_whole_batch_on_disk() {
    let home = home::TestSandbox::create();
    let mut db = open(home.home()).unwrap();
    let small = || Record {
        time: "2026-12-24T00:00:00Z".into(),
        ..Record::default()
    };
    let call = |r: Record| Box::new(r.recorded().unwrap());
    insert(&mut db, &[call(small())]).unwrap();
    // Cap only this real database connection at its current page count.
    // Growing a details entry now makes SQLite return SQLITE_FULL.
    let pages: i64 = db.query_row("PRAGMA page_count", [], |r| r.get(0)).unwrap();
    let limit: i64 = db
        .query_row(&format!("PRAGMA max_page_count={pages}"), [], |r| r.get(0))
        .unwrap();
    assert_eq!(limit, pages);
    let large = Record {
        error: "x".repeat(128 * 1024),
        ..small()
    };
    let e = insert(&mut db, &[call(small()), call(large)]).unwrap_err();
    assert!(matches!(e, super::Error::Retry(_)));
    assert!(e.to_string().contains("database or disk is full"), "{e}");
    drop(db);
    let db = open(home.home()).unwrap();
    for table in ["calls", "details"] {
        let n: i64 = db
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1);
    }
}
