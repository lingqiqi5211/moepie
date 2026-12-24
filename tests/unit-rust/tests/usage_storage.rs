use std::{
    collections::BTreeSet,
    fs,
    path::Path,
    thread,
    time::{Duration, Instant},
};

use moepie_core::{
    fs_store::FileLock,
    usage::{Error, Record, SqliteLedger},
};
use moepie_unit_tests::{TestSandbox, role};
use rusqlite::Connection;

fn sample(id: impl ToString) -> Record {
    Record {
        time: "2026-09-21T12:34:56.123456789+02:00".into(),
        agent: "demo".into(),
        provider: "fixture".into(),
        request_id: id.to_string(),
        model: "Model 🪶".into(),
        input: 12,
        output: 30,
        ms: 645,
        ttft_ms: 245,
        status: 200,
        ..Record::default()
    }
}

fn append(db: &SqliteLedger, id: impl ToString) {
    db.try_append(sample(id).recorded().unwrap()).unwrap();
}

fn log(dir: &Path) -> Vec<Record> {
    let lines = fs::read_to_string(dir.join("usage.jsonl")).unwrap();
    assert!(lines.ends_with('\n'));
    lines
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn count(db: &Connection) -> i64 {
    db.query_row(
        "SELECT count(*) FROM calls JOIN details USING(id)",
        [],
        |r| r.get(0),
    )
    .unwrap()
}

#[test]
fn wal_migrates_v1_without_renumbering_or_reexporting() {
    let home = TestSandbox::new();
    let dir = home.path("new/ledger");
    let book = SqliteLedger::open(&dir).unwrap();
    append(&book, 1);
    let path = book.database_path().to_owned();
    drop(book);
    let db = Connection::open(&path).unwrap();
    let mode: String = db
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
    assert_eq!(count(&db), 1);
    db.execute_batch(
        "DROP INDEX by_account; ALTER TABLE calls DROP COLUMN account_id;
        ALTER TABLE calls DROP COLUMN app; ALTER TABLE details DROP COLUMN attempts;
        DROP TABLE usage_holds; DROP INDEX by_issuer; ALTER TABLE calls DROP COLUMN issuer;
        DROP INDEX reported_ids; DROP TABLE usage_export; DROP TABLE usage_clears; PRAGMA user_version=1;",
    )
    .unwrap();
    drop(db);
    let book = SqliteLedger::open(&dir).unwrap();
    append(&book, 2);
    book.flush().unwrap();
    let db = Connection::open(&path).unwrap();
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        8
    );
    assert_eq!(
        db.query_row(
            "SELECT id FROM calls INDEXED BY by_account WHERE account_id='' AND app='' ORDER BY id",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
    assert_eq!(log(&dir), [sample(1), sample(2)]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for name in [
            "usage.sqlite3",
            "usage.sqlite3-wal",
            "usage.sqlite3-shm",
            "usage.jsonl",
        ] {
            assert_eq!(
                fs::metadata(dir.join(name)).unwrap().permissions().mode() & 0o077,
                0,
                "{name}"
            );
        }
    }
}

#[test]
fn refuses_damaged_foreign_empty_and_newer_databases() {
    let home = TestSandbox::new();
    for (i, bytes) in [b"not a database".as_slice(), b""].into_iter().enumerate() {
        let dir = home.path(&i.to_string());
        fs::create_dir(&dir).unwrap();
        let path = dir.join("usage.sqlite3");
        fs::write(&path, bytes).unwrap();
        assert!(matches!(SqliteLedger::open(&dir), Err(Error::Database(_))));
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert!(!dir.join("usage.jsonl").exists());
    }
    for change in [
        "PRAGMA user_version=300",
        "PRAGMA application_id=1",
        "DELETE FROM details",
    ] {
        let dir = home.path(&change.replace([' ', '='], "_"));
        let book = SqliteLedger::open(&dir).unwrap();
        append(&book, change);
        let path = book.database_path().to_owned();
        drop(book);
        Connection::open(&path)
            .unwrap()
            .execute_batch(change)
            .unwrap();
        assert!(matches!(SqliteLedger::open(&dir), Err(Error::Database(_))));
        assert_eq!(log(&dir), [sample(change)]);
    }
}

#[test]
fn resumes_exact_bytes_after_a_torn_line_or_deleted_export() {
    let home = TestSandbox::new();
    let dir = home.home();
    let path = home.path("usage.jsonl");
    let book = SqliteLedger::open(dir).unwrap();
    for id in [1, 1, 2] {
        append(&book, id);
    }
    drop(book);
    let original = fs::read(&path).unwrap();
    let mut cuts = vec![0, original.len() - 1, original.len()];
    for (i, byte) in original.iter().enumerate() {
        if matches!(byte, b'\n' | 0xf0) {
            cuts.push(i + 1);
        }
    }
    for cut in cuts {
        if cut == 0 {
            fs::remove_file(&path).unwrap();
        } else {
            fs::write(&path, &original[..cut]).unwrap();
        }
        drop(SqliteLedger::open(dir).unwrap());
        assert_eq!(fs::read(&path).unwrap(), original);
    }
    assert_eq!(log(dir), [sample(1), sample(1), sample(2)]);
    let mut partial = original[..8].to_vec();
    partial[2] = b'x';
    fs::write(&path, &partial).unwrap();
    drop(SqliteLedger::open(dir).unwrap());
    partial.push(b'\n');
    assert_eq!(fs::read(&path).unwrap(), partial);
    let mut changed = original;
    let n = changed.len();
    changed[n - 3] = b'9';
    fs::write(&path, &changed).unwrap();
    drop(SqliteLedger::open(dir).unwrap());
    assert_eq!(fs::read(path).unwrap(), changed);
}

#[test]
fn a_legacy_prefix_is_never_imported_or_overwritten() {
    let home = TestSandbox::new();
    let path = home.path("usage.jsonl");
    let older = format!("{}\n", serde_json::to_string(&sample("legacy")).unwrap());
    fs::write(&path, &older).unwrap();
    let book = SqliteLedger::open(home.home()).unwrap();
    append(&book, 1);
    book.flush().unwrap();
    assert_eq!(count(&Connection::open(book.database_path()).unwrap()), 1);
    drop(book);
    assert_eq!(log(home.home()), [sample("legacy"), sample(1)]);
    fs::write(&path, &older).unwrap();
    drop(SqliteLedger::open(home.home()).unwrap());
    assert_eq!(log(home.home()), [sample("legacy"), sample(1)]);
    fs::write(&path, "short").unwrap();
    drop(SqliteLedger::open(home.home()).unwrap());
    assert_eq!(fs::read_to_string(&path).unwrap(), "short\n");
}

#[test]
fn export_io_failure_is_visible_and_retry_does_not_duplicate_the_call() {
    let home = TestSandbox::new();
    let book = SqliteLedger::open(home.home()).unwrap();
    let path = home.path("usage.jsonl");
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    append(&book, 1);
    assert!(matches!(book.flush(), Err(Error::Export(_))));
    assert!(matches!(book.health(), Err(Error::Export(_))));
    assert_eq!(count(&Connection::open(book.database_path()).unwrap()), 1);
    fs::remove_dir(&path).unwrap();
    book.flush().unwrap();
    book.health().unwrap();
    assert_eq!(log(home.home()), [sample(1)]);
}

#[test]
fn failed_transaction_stops_the_writer_and_rolls_back_both_tables() {
    let home = TestSandbox::new();
    let book = SqliteLedger::open(home.home()).unwrap();
    let db = Connection::open(book.database_path()).unwrap();
    db.execute_batch(
        "CREATE TRIGGER refuse BEFORE INSERT ON details BEGIN SELECT RAISE(ABORT,'refused'); END;",
    )
    .unwrap();
    append(&book, 3);
    assert!(book.flush().unwrap_err().to_string().contains("refused"));
    assert!(book.health().is_err());
    assert!(matches!(
        book.try_append(sample(4).recorded().unwrap()),
        Err(Error::Database(_))
    ));
    assert_eq!(
        db.query_row("SELECT count(*) FROM calls", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert_eq!(fs::metadata(home.path("usage.jsonl")).unwrap().len(), 0);
}

#[test]
fn busy_retries_the_pending_batch_and_recovers_without_reopening() {
    let home = TestSandbox::new();
    let book = SqliteLedger::open(home.home()).unwrap();
    let db = Connection::open(book.database_path()).unwrap();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    append(&book, "held");
    let start = Instant::now();
    loop {
        match book.health() {
            Err(Error::Retry(_)) => break,
            Ok(()) if start.elapsed() < Duration::from_secs(4) => {
                thread::sleep(Duration::from_millis(10))
            }
            result => panic!("expected a pending write, got {result:?}"),
        }
    }
    append(&book, "queued");
    assert_eq!(count(&db), 0);
    db.execute_batch("ROLLBACK").unwrap();
    book.flush().unwrap();
    book.health().unwrap();
    append(&book, "after");
    book.flush().unwrap();
    assert_eq!(count(&db), 3);
    assert_eq!(
        log(home.home()),
        [sample("held"), sample("queued"), sample("after")]
    );
}

#[test]
fn a_locked_database_never_blocks_enqueue_or_changes_timing() {
    let home = TestSandbox::new();
    let book = SqliteLedger::open(home.home()).unwrap();
    let db = Connection::open(book.database_path()).unwrap();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    let mut n = 0;
    for id in 0..6000 {
        match book.try_append(sample(id).finish(Duration::from_millis(1045)).unwrap()) {
            Ok(()) => n += 1,
            Err(Error::Full) => break,
            e => panic!("{e:?}"),
        }
    }
    assert!((4096..6000).contains(&n));
    assert_eq!(count(&db), 0);
    db.execute_batch("COMMIT").unwrap();
    book.flush().unwrap();
    assert_eq!(count(&db), n);
    assert_eq!(
        db.query_row("SELECT sum(decode_ms) FROM calls", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        n * 800
    );
    assert!(
        log(home.home())
            .iter()
            .all(|r| r.ms == 1045 && r.ttft_ms == 245)
    );
}

#[test]
fn helper_program() {
    let Some(role) = role() else {
        // When invoked directly, exercise two live handles in one process.
        let home = TestSandbox::new();
        let first = SqliteLedger::open(home.home()).unwrap();
        let second = SqliteLedger::open(home.home()).unwrap();
        append(&first, "one");
        first.flush().unwrap();
        append(&second, "two");
        second.flush().unwrap();
        assert_eq!(log(home.home()), [sample("one"), sample("two")]);
        return;
    };
    let (job, dir) = role.split_once(' ').unwrap();
    let dir = Path::new(dir);
    let book = SqliteLedger::open(dir).unwrap();
    if job == "export" {
        let _lock = FileLock::take(&dir.join("usage.export.lock"), Duration::ZERO).unwrap();
        append(&book, "pending");
        book.flush().unwrap();
        panic!("the export lock must block the writer");
    }
    if job == "kill" {
        append(&book, "committed");
        book.flush().unwrap();
        let db = Connection::open(book.database_path()).unwrap();
        db.execute_batch(
            "PRAGMA cache_size=2; BEGIN IMMEDIATE; DELETE FROM details; DELETE FROM calls;
            CREATE TABLE scratch(data BLOB); INSERT INTO scratch VALUES(zeroblob(1048576))",
        )
        .unwrap();
        fs::write(dir.join("writing"), "ready").unwrap();
        loop {
            thread::park();
        }
    }
    for i in 0..128 {
        append(&book, format!("{job}-{i}"));
    }
    book.flush().unwrap();
}

#[test]
fn two_processes_and_local_threads_share_a_consistent_wal() {
    let home = TestSandbox::new();
    let dir = home.path("shared");
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut children: Vec<_> = ["a", "b"]
        .map(|job| {
            home.helper(&format!("{job} {}", dir.display()))
                .spawn()
                .unwrap()
        })
        .into();
    let book = SqliteLedger::open(&dir).unwrap();
    let db = Connection::open(book.database_path()).unwrap();
    thread::scope(|scope| {
        for job in ["c", "d"] {
            let ledger = &book;
            scope.spawn(move || {
                for n in 0..128 {
                    append(ledger, format!("{job}-{n}"));
                }
                ledger.flush().unwrap();
            });
        }
        for _ in 0..128 {
            assert!(
                db.query_row(
                    "SELECT (SELECT count(*) FROM calls)=(SELECT count(*) FROM details)",
                    [],
                    |r| r.get::<_, bool>(0)
                )
                .unwrap()
            );
        }
    });
    for child in &mut children {
        assert!(rt.block_on(child.wait()).unwrap().success());
    }
    assert_eq!(count(&db), 512);
    let records = log(&dir);
    assert_eq!(records.len(), 512);
    assert_eq!(
        records
            .iter()
            .map(|r| &r.request_id)
            .collect::<BTreeSet<_>>()
            .len(),
        512
    );
    let mut stmt = db.prepare("SELECT line FROM details ORDER BY id").unwrap();
    let lines: Vec<String> = stmt
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        fs::read_to_string(dir.join("usage.jsonl")).unwrap(),
        lines.join("\n") + "\n"
    );
}

#[test]
fn killing_after_commit_before_export_resumes_once() {
    let home = TestSandbox::new();
    let dir = home.home();
    let book = SqliteLedger::open(dir).unwrap();
    let db = Connection::open(book.database_path()).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut child = home
        .helper(&format!("export {}", dir.display()))
        .spawn()
        .unwrap();
    let start = Instant::now();
    while count(&db) == 0 {
        assert!(start.elapsed() < Duration::from_secs(8));
        thread::sleep(Duration::from_millis(5));
    }
    rt.block_on(child.kill()).unwrap();
    assert_eq!(fs::metadata(home.path("usage.jsonl")).unwrap().len(), 0);
    drop(db);
    drop(book);
    let book = SqliteLedger::open(dir).unwrap();
    book.flush().unwrap();
    assert_eq!(log(dir), [sample("pending")]);
}

#[test]
fn killing_a_process_mid_transaction_preserves_only_committed_calls() {
    let home = TestSandbox::new();
    let dir = home.home();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut child = home
        .helper(&format!("kill {}", dir.display()))
        .spawn()
        .unwrap();
    let start = Instant::now();
    while !dir.join("writing").exists() {
        assert!(start.elapsed() < Duration::from_secs(20));
        thread::sleep(Duration::from_millis(5));
    }
    rt.block_on(child.kill()).unwrap();
    let book = SqliteLedger::open(dir).unwrap();
    append(&book, "next");
    book.flush().unwrap();
    assert_eq!(count(&Connection::open(book.database_path()).unwrap()), 2);
    assert_eq!(log(dir), [sample("committed"), sample("next")]);
}
