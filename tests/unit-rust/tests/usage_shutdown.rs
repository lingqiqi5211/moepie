use moepie_core::usage::{Error, Record, SqliteLedger};
use moepie_unit_tests::TestSandbox;
use rusqlite::Connection;
use std::{
    thread,
    time::{Duration, Instant},
};

fn locked(home: &TestSandbox) -> (SqliteLedger, Connection) {
    let book = SqliteLedger::open(home.home()).unwrap();
    let append = |n: usize| {
        book.try_append(
            Record {
                time: "2026-10-03T05:00:00Z".into(),
                request_id: n.to_string(),
                ..Default::default()
            }
            .recorded()
            .unwrap(),
        )
        .unwrap()
    };
    append(0);
    book.flush().unwrap();
    let lock = Connection::open(book.database_path()).unwrap();
    lock.execute_batch("BEGIN IMMEDIATE").unwrap();
    for n in 1..=1000 {
        append(n);
    }
    (book, lock)
}
fn persisted(home: &TestSandbox) -> i64 {
    let book = SqliteLedger::open(home.home()).unwrap();
    let count = Connection::open(book.database_path())
        .unwrap()
        .query_row(
            "SELECT count(DISTINCT line->>'rid') FROM details",
            [],
            |r| r.get(0),
        )
        .unwrap();
    book.close().unwrap();
    count
}

#[test]
fn drop_retries_all_batches_when_another_connection_releases_after_two_seconds() {
    let home = TestSandbox::new();
    let (book, lock) = locked(&home);
    let release = thread::spawn(move || {
        thread::sleep(Duration::from_secs(2));
        lock.execute_batch("ROLLBACK").unwrap();
    });
    drop(book);
    release.join().unwrap();
    assert_eq!(persisted(&home), 1001);
    assert_eq!(
        std::fs::read_to_string(home.path("usage.jsonl"))
            .unwrap()
            .lines()
            .count(),
        1001
    );
}

#[test]
fn close_limits_retries_and_counts_the_pending_batch_and_queue_only() {
    let home = TestSandbox::new();
    let (book, lock) = locked(&home);
    let start = Instant::now();
    let error = book
        .close_with_timeout(Duration::from_millis(850))
        .unwrap_err();
    let elapsed = start.elapsed();
    assert!(
        (Duration::from_millis(800)..Duration::from_secs(3)).contains(&elapsed),
        "{elapsed:?}"
    );
    assert_eq!(error.unwritten, 1000);
    assert!(matches!(error.cause, Error::Database(_) | Error::Retry(_)));
    lock.execute_batch("ROLLBACK").unwrap();
    drop(lock);
    assert_eq!(persisted(&home), 1);
}
