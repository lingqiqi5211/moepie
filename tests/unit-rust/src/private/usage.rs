use super::{Record, insert, open};

#[path = "../../../support/home.rs"]
#[allow(dead_code)]
mod home;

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
