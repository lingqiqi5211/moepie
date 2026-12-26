use super::{Arc, SqlWriter, SqliteLedger, database, export};
use crate::usage::parse_reported;
use rusqlite::functions::FunctionFlags;
use std::sync::mpsc;
use std::time::Duration;

#[test]
fn small5_writer_before_directory_creation() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("pending");
    let db = dir.join(database::FILE);
    let early = SqlWriter::shared(&dir.join("absent/..").join(database::FILE));
    let direct = SqlWriter::shared(&db);
    assert!(Arc::ptr_eq(&direct, &early));
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(&db, []).unwrap();
    assert!(Arc::ptr_eq(&direct, &SqlWriter::shared(&db)));
    let empty = SqliteLedger::reporting(std::path::Path::new(""), Default::default());
    assert!(Arc::ptr_eq(
        &empty.health.sql,
        &SqlWriter::shared(&std::env::current_dir().unwrap().join(database::FILE))
    ));
}

#[cfg(unix)]
#[test]
fn small5_writer_missing_descendant_of_symlink() {
    let root = tempfile::tempdir().unwrap();
    let real = root.path().join("real");
    let link = root.path().join("link");
    std::fs::create_dir(&real).unwrap();
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let before = SqlWriter::shared(&link.join("pending/db").join(database::FILE));
    let dir = real.join("pending/db");
    std::fs::create_dir_all(&dir).unwrap();
    assert!(Arc::ptr_eq(
        &before,
        &SqlWriter::shared(&dir.join(database::FILE))
    ));
}

#[cfg(windows)]
#[test]
fn small5_writer_windows_case_before_creation() {
    let root = tempfile::tempdir().unwrap();
    let first = SqlWriter::shared(&root.path().join("Pending").join(database::FILE));
    let dir = root.path().join("pending");
    std::fs::create_dir(&dir).unwrap();
    assert!(Arc::ptr_eq(
        &first,
        &SqlWriter::shared(&dir.join(database::FILE))
    ));
}

#[test]
fn fix3_writer_scopes_follow_the_database() {
    let home = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let active = SqliteLedger::open(home.path()).unwrap();
    let report = SqliteLedger::reporting(&home.path().join("."), Default::default());
    let separate = SqliteLedger::reporting(other.path(), Default::default());
    let _held = active.write_guard();
    assert!(separate.health.sql.0.try_lock().is_ok());
    assert!(matches!(
        report.health.sql.0.try_lock(),
        Err(std::sync::TryLockError::WouldBlock)
    ));
}

#[test]
fn fix3_management_transactions_wait_for_writer() {
    let home = tempfile::tempdir().unwrap();
    let active = SqliteLedger::open(home.path()).unwrap();
    let report = SqliteLedger::reporting(home.path(), Default::default());
    let now = "2026-05-20T00:00:00Z".parse().unwrap();
    let batch = || {
        parse_reported(br#"[{"rid":"one","agent":"demo","provider":"p","model":"m","status":200,"t":"2026-05-19T00:10:00Z","in":10}]"#, now).unwrap()
    };
    assert_eq!(report.ingest_reported(batch()).unwrap().accepted, 1);
    // A duplicate doesn't export. A wait on the checkpoint alone cannot pass this test.
    std::thread::scope(|scope| {
        let held = report.write_guard();
        let (ready, started) = mpsc::channel();
        let (done, results) = mpsc::channel();
        for op in ["ingest", "clear"] {
            let (ready, done, ledger) = (ready.clone(), done.clone(), &report);
            scope.spawn(move || {
                ready.send(()).unwrap();
                if op == "clear" {
                    ledger.clear_usage("", "", now).unwrap();
                } else {
                    assert_eq!(ledger.ingest_reported(batch()).unwrap().skipped, 1);
                }
                done.send(op).unwrap();
            });
        }
        drop(ready);
        drop(done);
        started.recv().unwrap();
        started.recv().unwrap();
        let early = results.recv_timeout(Duration::from_millis(150));
        drop(held);
        assert_eq!(early, Err(mpsc::RecvTimeoutError::Timeout));
        let mut completed = [results.recv().unwrap(), results.recv().unwrap()];
        completed.sort();
        assert_eq!(completed, ["clear", "ingest"]);
    });
    active.close().unwrap();
}

#[test]
fn budget_and_export_checkpoint_holds_the_writer_during_sql() {
    let home = tempfile::tempdir().unwrap();
    let db = database::open(home.path()).unwrap();
    let writer = Arc::new(SqlWriter::default());
    let observed = writer.clone();
    // Observe the actual INSERT even when the exporter finishes between calls.
    db.create_scalar_function(
        "writer_held",
        0,
        FunctionFlags::SQLITE_INNOCUOUS,
        move |_| {
            Ok(matches!(
                observed.0.try_lock(),
                Err(std::sync::TryLockError::WouldBlock)
            ))
        },
    )
    .unwrap();
    db.execute_batch(
        "CREATE TEMP TABLE checkpoints(held INTEGER);
         CREATE TEMP TRIGGER checkpoint AFTER INSERT ON usage_export
         BEGIN INSERT INTO checkpoints VALUES(writer_held()); END;",
    )
    .unwrap();
    export::sync(&db, home.path(), &writer).unwrap();
    let held: bool = db
        .query_row("SELECT held FROM checkpoints", [], |r| r.get(0))
        .unwrap();
    assert!(held, "checkpoint raced the budget writer");
    assert!(writer.0.try_lock().is_ok());
}
