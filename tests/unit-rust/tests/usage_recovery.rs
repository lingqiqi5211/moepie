use moepie_core::usage::{Error, Filter, Ledger, Record, SqliteLedger};
use moepie_unit_tests::TestSandbox;
use std::{
    fs,
    path::Path,
    thread,
    time::{Duration, Instant},
};

fn append(db: &SqliteLedger, id: &str) {
    db.try_append(
        Record {
            time: "2026-12-24T00:00:00Z".into(),
            provider: "fixture".into(),
            request_id: id.into(),
            status: 200,
            ..Default::default()
        }
        .recorded()
        .unwrap(),
    )
    .unwrap();
}
fn write(dir: &Path, id: &str) {
    let db = SqliteLedger::open(dir).unwrap();
    append(&db, id);
    db.flush().unwrap();
    db.health().unwrap();
}
fn ids(dir: &Path) -> Vec<String> {
    fs::read_to_string(dir.join("usage.jsonl"))
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str::<Record>(s).unwrap().request_id)
        .collect()
}

#[test]
fn unfinished_legacy_line_is_preserved_before_the_first_append() {
    let home = TestSandbox::new();
    let path = home.path("usage.jsonl");
    let partial = b"first\n{\"t\":\"2026\xe7";
    fs::write(&path, partial).unwrap();
    write(home.home(), "one");
    let bytes = fs::read(&path).unwrap();
    assert_eq!(&bytes[..partial.len()], partial);
    assert_eq!(bytes[partial.len()], b'\n');
    assert_eq!(
        serde_json::from_slice::<Record>(&bytes[partial.len() + 1..])
            .unwrap()
            .request_id,
        "one"
    );
    drop(SqliteLedger::open(home.home()).unwrap());
    assert_eq!(fs::read(path).unwrap(), bytes);
}

#[test]
fn deleted_prefixed_export_rebuilds_only_the_sqlite_rows() {
    let home = TestSandbox::new();
    let path = home.path("usage.jsonl");
    fs::write(&path, "{\"rid\":\"old\"}\n").unwrap();
    write(home.home(), "one");
    fs::remove_file(path).unwrap();
    write(home.home(), "two");
    assert_eq!(ids(home.home()), ["one", "two"]);
}

#[test]
fn external_append_preserves_extra_bytes_and_still_exports_pending_rows_once() {
    let home = TestSandbox::new();
    let dir = home.home();
    let path = home.path("usage.jsonl");
    write(dir, "one");
    let mut bytes = fs::read(&path).unwrap();
    bytes.extend_from_slice(b"{\"rid\":\"extra\"}\n");
    fs::write(&path, &bytes).unwrap();
    drop(SqliteLedger::open(dir).unwrap());
    assert_eq!(fs::read(&path).unwrap(), bytes);
    let db = SqliteLedger::open(dir).unwrap();
    bytes.extend_from_slice(b"{\"rid\":\"more\"}\n");
    fs::write(&path, &bytes).unwrap();
    append(&db, "two");
    db.flush().unwrap();
    drop(db);
    write(dir, "three");
    assert!(fs::read(path).unwrap().starts_with(&bytes));
    assert_eq!(ids(dir), ["one", "extra", "more", "two", "three"]);
}

#[test]
fn idle_export_reanchors_extra_bytes_before_any_new_call() {
    let home = TestSandbox::new();
    let path = home.path("usage.jsonl");
    write(home.home(), "one");
    let mut bytes = fs::read(&path).unwrap();
    bytes.extend_from_slice(b"{\"rid\":\"owner\"}\n");
    fs::write(&path, &bytes).unwrap();
    let db = SqliteLedger::open(home.home()).unwrap();
    db.flush().unwrap();
    db.health().unwrap();
    assert_eq!(fs::read(&path).unwrap(), bytes);
    append(&db, "two");
    db.close().unwrap();
    assert_eq!(ids(home.home()), ["one", "owner", "two"]);
}

#[test]
fn equal_length_last_line_edit_becomes_part_of_the_opaque_prefix() {
    let home = TestSandbox::new();
    let path = home.path("usage.jsonl");
    write(home.home(), "one");
    let before = fs::read_to_string(&path).unwrap();
    let edited = before.replace("one", "new");
    assert_ne!(edited, before);
    assert_eq!(edited.len(), before.len());
    fs::write(&path, &edited).unwrap();
    let db = SqliteLedger::open(home.home()).unwrap();
    db.flush().unwrap();
    let mapping = rusqlite::Connection::open(db.database_path())
        .unwrap()
        .query_row("SELECT logical, physical FROM usage_export", [], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
        })
        .unwrap();
    assert_eq!(mapping, (before.len() as i64, edited.len() as i64));
    append(&db, "two");
    db.close().unwrap();
    assert!(fs::read_to_string(path).unwrap().starts_with(&edited));
    assert_eq!(ids(home.home()), ["new", "two"]);
}

#[test]
fn complete_line_before_a_stale_checkpoint_and_user_append_is_not_replayed() {
    let home = TestSandbox::new();
    let path = home.path("usage.jsonl");
    write(home.home(), "one");
    write(home.home(), "two");
    rusqlite::Connection::open(home.path("usage.sqlite3"))
        .unwrap()
        .execute(
            "UPDATE usage_export SET sent=(SELECT end_byte FROM details WHERE id=1)",
            [],
        )
        .unwrap();
    let mut bytes = fs::read(&path).unwrap();
    bytes.extend_from_slice(b"{\"rid\":\"owner\"}\n");
    fs::write(&path, &bytes).unwrap();
    write(home.home(), "three");
    assert!(fs::read(path).unwrap().starts_with(&bytes));
    assert_eq!(ids(home.home()), ["one", "two", "owner", "three"]);
}

fn unavailable(home: &TestSandbox, release: impl FnOnce()) {
    let db = SqliteLedger::open(home.home()).unwrap();
    assert!(matches!(db.health(), Err(Error::Export(_))));
    append(&db, "held");
    assert!(matches!(db.flush(), Err(Error::Export(_))));
    assert_eq!(db.totals(&Filter::default()).unwrap().requests, 1);
    release();
    let start = Instant::now();
    while let Err(e) = db.health() {
        assert!(start.elapsed() < Duration::from_secs(6), "{e}");
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(ids(home.home()), ["held"]);
    append(&db, "new");
    db.flush().unwrap();
    assert_eq!(ids(home.home()), ["held", "new"]);
}

#[test]
fn unavailable_export_at_creation_recovers_even_while_idle() {
    let home = TestSandbox::new();
    let path = home.path("usage.jsonl");
    fs::create_dir(&path).unwrap();
    unavailable(&home, || fs::remove_dir(path).unwrap());
}

#[cfg(windows)]
#[test]
fn exclusively_open_export_does_not_block_the_ledger() {
    use std::os::windows::fs::OpenOptionsExt;
    let home = TestSandbox::new();
    drop(SqliteLedger::open(home.home()).unwrap());
    let lock = fs::File::options()
        .read(true)
        .share_mode(0)
        .open(home.path("usage.jsonl"))
        .unwrap();
    unavailable(&home, || drop(lock));
}

#[test]
fn restoring_an_older_database_keeps_the_newer_export_in_place() {
    let home = TestSandbox::new();
    let dir = home.home();
    write(dir, "old");
    let db = home.path("usage.sqlite3");
    let backup = home.path("backup");
    fs::copy(&db, &backup).unwrap();
    write(dir, "newer");
    let path = home.path("usage.jsonl");
    let before = fs::read(&path).unwrap();
    fs::copy(backup, db).unwrap();
    write(dir, "restored");
    let reopened = SqliteLedger::open(dir).unwrap();
    assert_eq!(reopened.totals(&Filter::default()).unwrap().requests, 2);
    assert!(fs::read(path).unwrap().starts_with(&before));
    assert_eq!(ids(dir), ["old", "newer", "restored"]);
}
