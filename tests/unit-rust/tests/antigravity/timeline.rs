use moepie_core::{
    accounts::{
        Error,
        antigravity::timeline::{Event, read, record},
    },
    clock::Timestamp,
};
use moepie_unit_tests::TestSandbox;
use std::fs;

const FILE: &str = "agy-active-history.json";

fn event(at: &str, prev: &str, user: &str) -> Event {
    Event {
        at: at.parse().unwrap(),
        prev: prev.into(),
        user: user.into(),
    }
}

#[test]
fn history_reads_old_rows_and_coalesces_out_of_order_confirmation() {
    let h = TestSandbox::new();
    fs::write(
        h.path(FILE),
        br#"[{"at":"2026-12-10T10:00:00Z","user":"b@example.invalid","prev":"a@example.invalid"}]"#,
    )
    .unwrap();
    let next = event(
        "2026-12-10T12:00:00.123999Z",
        "b@example.invalid",
        "c@example.invalid",
    );
    record(h.home(), next.clone()).unwrap();
    record(
        h.home(),
        event("2026-12-10T11:00:00Z", "", "B@EXAMPLE.INVALID"),
    )
    .unwrap();
    let since: Timestamp = "2026-12-10T11:30:00Z".parse().unwrap();
    let rows = read(h.home(), Some(since)).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].user, "b@example.invalid");
    assert_eq!(rows[0].prev, "a@example.invalid");
    assert_eq!(rows[1].user, "c@example.invalid");
    assert_eq!(rows[1].prev, "b@example.invalid");
    assert_eq!(rows[1].at.to_string(), "2026-12-10T12:00:00.123Z");
    let tail = read(h.home(), Some("2026-12-10T13:00:00Z".parse().unwrap())).unwrap();
    assert_eq!(tail.len(), 1);
    assert_eq!(tail[0].user, "c@example.invalid");
}

#[test]
fn retention_preserves_one_anchor_and_rejects_overwriting_damaged_history() {
    let h = TestSandbox::new();
    for (at, user) in [
        ("2026-09-01T00:00:00Z", "a@example.invalid"),
        ("2026-10-01T00:00:00Z", "b@example.invalid"),
        ("2026-12-01T00:00:00Z", "c@example.invalid"),
    ] {
        record(h.home(), event(at, "", user)).unwrap();
    }
    let rows = read(h.home(), None).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].user, "b@example.invalid");
    let path = h.path(FILE);
    let damaged = b"[{\"at\": ";
    fs::write(&path, damaged).unwrap();
    let change = event("2026-12-02T00:00:00Z", "", "d@example.invalid");
    assert!(matches!(read(h.home(), None), Err(Error::InvalidData)));
    assert_eq!(record(h.home(), change), Err(Error::InvalidData));
    assert_eq!(fs::read(path).unwrap(), damaged);
}
