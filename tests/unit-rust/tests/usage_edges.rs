use jiff::{Timestamp, tz::TimeZone};
use moepie_core::usage::{Error, Filter, Ledger, Record, SqliteLedger, Unit};
use moepie_unit_tests::TestSandbox;
use rusqlite::Connection;
use std::fs;

fn record() -> Record {
    Record {
        time: "2026-01-01T00:00:00Z".into(),
        status: 200,
        provider: "fixture".into(),
        ..Default::default()
    }
}

#[test]
fn short_decode_needs_at_least_one_hundred_ms_even_at_low_speed() {
    for (window, eligible) in [(99, false), (100, true)] {
        let call = Record {
            output: 1,
            ttft_ms: 50,
            ms: window + 50,
            ..record()
        }
        .recorded()
        .unwrap();
        assert_eq!(call.decode().map(|d| d.ms), eligible.then_some(window));
    }
}

#[test]
fn answer_burst_excludes_only_more_than_twenty_times_the_reasoning_rate() {
    for (visible, eligible) in [(199, true), (200, true), (201, false)] {
        let call = Record {
            output: 10 + visible,
            reasoning: 10,
            ttft_ms: 100,
            first_text_ms: 1100,
            ms: 2100,
            ..record()
        }
        .recorded()
        .unwrap();
        assert_eq!(call.decode().map(|d| d.tokens), eligible.then_some(visible));
    }
}

#[test]
fn day_points_cross_spring_and_autumn_at_local_midnight() {
    let home = TestSandbox::new();
    let db = SqliteLedger::open(home.home()).unwrap();
    let zone = TimeZone::get("America/New_York").unwrap();
    for (day, midnight, hours) in [
        ("2026-03-08", "2026-03-09T00:00:00-04:00", 23),
        ("2026-11-01", "2026-11-02T00:00:00-05:00", 25),
    ] {
        let next: Timestamp = midnight.parse().unwrap();
        let before = next
            .checked_sub(std::time::Duration::from_nanos(1))
            .unwrap();
        for at in [before, next, next] {
            db.try_append(
                Record {
                    time: at.to_string(),
                    ..record()
                }
                .recorded()
                .unwrap(),
            )
            .unwrap();
        }
        db.flush().unwrap();
        let filter = Filter::calendar(next, 2, &zone).unwrap();
        let pts = db.series(&filter, Unit::Day, &zone).unwrap();
        assert_eq!(pts.len(), 2);
        assert_eq!(zone.to_datetime(pts[0].start).date().to_string(), day);
        assert_eq!(pts[1].start, next);
        assert_eq!(next.as_second() - pts[0].start.as_second(), hours * 3600);
        assert_eq!([pts[0].totals.requests, pts[1].totals.requests], [1, 2]);
    }
}

#[test]
fn clean_close_hint_is_consumed_and_crash_fallback_rechecks_pairs() {
    let home = TestSandbox::new();
    let dir = home.home();
    let db = SqliteLedger::open(dir).unwrap();
    db.try_append(record().recorded().unwrap()).unwrap();
    db.flush().unwrap();
    let path = db.database_path().to_owned();
    drop(db);
    let marker = home.path("usage.clean");
    let hint = fs::read(&marker).unwrap();
    assert!(!hint.is_empty());
    let next = SqliteLedger::open(dir).unwrap();
    assert!(fs::read(&marker).unwrap().is_empty());
    drop(next);
    fs::remove_file(&marker).unwrap();
    #[cfg(unix)]
    {
        let other = home.path("unrelated");
        fs::write(&other, b"unchanged").unwrap();
        std::os::unix::fs::symlink(&other, &marker).unwrap();
        drop(SqliteLedger::open(dir).unwrap());
        assert_eq!(fs::read(other).unwrap(), b"unchanged");
        fs::remove_file(marker).unwrap();
    }
    Connection::open(path)
        .unwrap()
        .execute_batch("DELETE FROM details")
        .unwrap();
    assert!(
        matches!(SqliteLedger::open(dir),Err(Error::Database(e)) if e.contains("incomplete usage rows"))
    );
}

#[test]
fn quick_check_rejects_a_damaged_index_page_with_an_intact_schema() {
    let home = TestSandbox::new();
    let db = SqliteLedger::open(home.home()).unwrap();
    db.try_append(record().recorded().unwrap()).unwrap();
    db.flush().unwrap();
    let path = db.database_path().to_owned();
    drop(db);
    let sql = Connection::open(&path).unwrap();
    let page: u32 = sql
        .query_row(
            "SELECT rootpage FROM sqlite_schema WHERE name='by_session'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let size: u32 = sql.query_row("PRAGMA page_size", [], |r| r.get(0)).unwrap();
    drop(sql);
    let mut bytes = fs::read(&path).unwrap();
    let index = ((page - 1) * size) as usize;
    assert_eq!(bytes[index], 10); // leaf index page
    // A cell pointer into the header invalidates a real page without
    // changing the schema, either table or the database header.
    bytes[index + 8..index + 10].copy_from_slice(&1u16.to_be_bytes());
    fs::write(&path, &bytes).unwrap();
    let sql = Connection::open(&path).unwrap();
    let report: String = sql
        .query_row("PRAGMA quick_check(1)", [], |r| r.get(0))
        .unwrap();
    assert_ne!(report, "ok");
    drop(sql);
    assert!(
        matches!(SqliteLedger::open(home.home()),Err(Error::Database(message)) if message==report)
    );
    assert_eq!(fs::read(&path).unwrap(), bytes);
}

#[test]
fn reply_loop_label_requires_failure() {
    let home = TestSandbox::new();
    let db = SqliteLedger::open(home.home()).unwrap();
    for status in [200, 502] {
        db.try_append(
            Record {
                status,
                err_type: "reply_loop".into(),
                ..record()
            }
            .recorded()
            .unwrap(),
        )
        .unwrap();
    }
    db.flush().unwrap();
    let totals = db.totals(&Filter::default()).unwrap();
    assert_eq!((totals.requests, totals.errors, totals.loops), (2, 1, 1));
}
