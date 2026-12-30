use std::{cell::Cell, time::Duration};

use super::*;

#[cfg(windows)]
#[path = "auth_sharing.rs"]
mod sharing;

fn status<T>(result: Result<T, Status>, want: Status) {
    assert!(matches!(result, Err(found) if found == want));
}

fn lock(root: &Path) -> Guard {
    try_lock(root)
        .ok()
        .expect("take the credential system lock")
}

fn edit(key: &str, expected: Option<&str>, body: Option<&str>) -> Change {
    Change {
        key: key.to_owned(),
        body: body.map(str::to_owned),
        expected: [(key.to_owned(), expected.map(str::to_owned))].into(),
        markers: Default::default(),
        reconnect: false,
        observed: None,
    }
}

fn save(root: &Path, kind: Kind, change: &Change) -> Receipt {
    commit(&lock(root), kind, change, || Ok(()))
        .ok()
        .expect("save credentials")
}

fn set_mtime(path: &Path, timestamp: SystemTime) -> SystemTime {
    let file = fs::OpenOptions::new().write(true).open(path).unwrap();
    file.set_modified(timestamp).unwrap();
    file.metadata().unwrap().modified().unwrap()
}

#[test]
fn fresh_old_and_replaced_legacy_markers_stay_intact() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let marker = root.join(LEGACY);
    let previous = SystemTime::now() - Duration::from_secs(20);
    for owner in ["", "active"] {
        fs::write(&marker, owner).unwrap();
        status(try_lock(root), Status::Legacy);
        assert_eq!(fs::read(&marker).unwrap(), owner.as_bytes());
    }
    fs::write(&marker, "first-owner").unwrap();
    let old = set_mtime(&marker, previous);
    status(try_lock(root), Status::Legacy);
    fs::write(&marker, "second-owner").unwrap();
    assert_eq!(set_mtime(&marker, previous), old);
    status(try_lock(root), Status::Legacy);
    assert_eq!(fs::read(&marker).unwrap(), b"second-owner");
    assert_eq!(fs::metadata(&marker).unwrap().modified().unwrap(), old);
    let touched = set_mtime(&marker, SystemTime::now());
    assert!(touched > old);
    status(try_lock(root), Status::Legacy);
    assert_eq!(fs::metadata(&marker).unwrap().modified().unwrap(), touched);
    assert_eq!(fs::read(&marker).unwrap(), b"second-owner");
    assert!(!root.join(AUTH).exists() && !root.join(BACKUP).exists());
    fs::remove_file(&marker).unwrap();
    let _guard = lock(root);
}

#[test]
fn a_legacy_marker_arriving_under_the_system_lock_blocks_persistence() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let guard = lock(root);
    fs::write(root.join(LEGACY), "legacy").unwrap();
    status(
        commit(&guard, Kind::Set, &edit("a", None, Some("{}")), || {
            panic!("the legacy writer must stop the commit before claim")
        }),
        Status::Legacy,
    );
    drop(guard);
    assert!(!root.join(AUTH).exists() && !root.join(BACKUP).exists());
    assert_eq!(fs::read(root.join(LEGACY)).unwrap(), b"legacy");
}

#[test]
fn the_persistent_system_lock_excludes_other_handles_even_when_old() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let guard = lock(root);
    status(try_lock(root), Status::Busy);
    drop(guard);

    let path = root.join(LOCK);
    fs::write(&path, "system lock identity").unwrap();
    let old = set_mtime(&path, SystemTime::now() - Duration::from_secs(20));
    let peer = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();
    peer.try_lock().unwrap();
    status(try_lock(root), Status::Busy);
    peer.unlock().unwrap();
    drop(peer);

    let guard = lock(root);
    guard
        .verify()
        .ok()
        .expect("guard still names the same file");
    drop(guard);
    assert_eq!(fs::read(&path).unwrap(), b"system lock identity");
    assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), old);
}

#[test]
fn a_process_only_lock_cannot_commit_even_after_reading_a_valid_primary() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let before = br#"{"peer":{"key":"synthetic"}}"#;
    fs::write(root.join(AUTH), before).unwrap();
    fs::write(root.join(BACKUP), b"{}").unwrap();
    let guard = Guard {
        root: root.to_owned(),
        lock: FileLock::process_only(&root.join(LOCK)),
    };
    status(
        commit(&guard, Kind::Login, &edit("new", None, Some("{}")), || {
            panic!("a process-local reservation cannot authorize a save")
        }),
        Status::Unsupported,
    );
    drop(guard);
    assert_eq!(fs::read(root.join(AUTH)).unwrap(), before);
    assert_eq!(fs::read(root.join(BACKUP)).unwrap(), b"{}");
    let _guard = lock(root);
}

#[test]
fn lock_errors_keep_contention_distinct_from_unsupported_and_permission_failure() {
    assert!(lock_status(ErrorKind::Unsupported.into()) == Status::Unsupported);
    assert!(lock_status(ErrorKind::TimedOut.into()) == Status::Busy);
    assert!(lock_status(ErrorKind::PermissionDenied.into()) == Status::Failed);
    #[cfg(windows)]
    {
        for code in [32, 33] {
            assert!(lock_status(io::Error::from_raw_os_error(code)) == Status::Busy);
        }
        assert!(lock_status(io::Error::from_raw_os_error(5)) == Status::Failed);
    }
}

#[test]
fn login_preserves_order_raw_values_and_unrelated_edits() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let initial = br#"{
        "last": {"nested": [ 13.00, { "z":true, "a":false } ], "\ud801": "x"},
        "seat": {"3":3.0,"1":1,"name":"\u00e9","n":9007199254740993,"other":[-0,1e400]},
        "seat#duplicate": {"key":"synthetic","type":"api"}
    }"#;
    fs::write(root.join(AUTH), initial).unwrap();
    save(
        root,
        Kind::Set,
        &edit("peer", None, Some(r#"{"letter":"b","number":1}"#)),
    );
    let peer_snapshot = fs::read(root.join(AUTH)).unwrap();
    let mut change = edit(
        "seat",
        Some(r#"{"1":1,"3":3,"name":"é","n":9007199254740992,"other":[0,null]}"#),
        Some(r#"{"type":"api","key":"new","z":1,"a":2}"#),
    );
    change.expected.insert(
        "seat#duplicate".into(),
        Some(r#"{"key":"synthetic","type":"api"}"#.into()),
    );
    let receipt = save(root, Kind::Login, &change);
    assert!(receipt.previous.is_some() && receipt.version.is_some());
    assert_eq!(fs::read(root.join(BACKUP)).unwrap(), peer_snapshot);
    assert_eq!(
        fs::read_to_string(root.join(AUTH)).unwrap(),
        concat!(
            "{\n",
            r#"  "last": {"nested": [ 13.00, { "z":true, "a":false } ], "\ud801": "x"},"#,
            "\n",
            r#"  "seat": {"type":"api","key":"new","z":1,"a":2},"#,
            "\n",
            r#"  "peer": {"letter":"b","number":1}"#,
            "\n}\n",
        )
    );
    status(
        commit(&lock(root), Kind::Login, &change, || {
            panic!("stale compare reached claim")
        }),
        Status::Changed,
    );
}

#[test]
fn comparison_checks_all_expected_rows_and_non_index_property_order() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let bytes = br#"{"a":{"b":1,"a":2,"\uD801":"\uD802"},"a#duplicate":{"old":false},"null":null}"#;
    fs::write(root.join(AUTH), bytes).unwrap();
    let body = Some(r#"{"own":true}"#);
    let mut change = edit("a", Some(r#"{"a":2,"b":1,"\ud801":"\ud802"}"#), body);
    status(
        commit(&lock(root), Kind::Login, &change, || {
            panic!("property order is part of the revision")
        }),
        Status::Changed,
    );
    change.expected.insert(
        "a".into(),
        Some(r#"{"b":1,"a":2,"\ud801":"\ud802"}"#.into()),
    );
    change
        .expected
        .insert("a#duplicate".into(), Some(r#"{"old":true}"#.into()));
    status(
        commit(&lock(root), Kind::Login, &change, || {
            panic!("the duplicate changed")
        }),
        Status::Changed,
    );
    status(
        commit(&lock(root), Kind::Set, &edit("null", None, body), || {
            panic!("null is an existing row")
        }),
        Status::Changed,
    );
    let checked = save(
        root,
        Kind::Check,
        &edit("a", Some(r#"{"b":1,"a":2,"\ud801":"\ud802"}"#), None),
    );
    assert!(checked.previous.is_some() && checked.version.is_some());
    assert_eq!(fs::read(root.join(AUTH)).unwrap(), bytes);
    assert!(!root.join(BACKUP).exists());
}

#[test]
fn missing_or_changed_renew_marker_and_cancel_leave_the_primary_and_backup_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let initial = br#"{"a": {"refresh":"old"}}"#;
    fs::write(root.join(AUTH), initial).unwrap();
    fs::write(root.join(BACKUP), b"{}").unwrap();
    let mut change = edit(
        "a",
        Some(r#"{"refresh":"old"}"#),
        Some(r#"{"refresh":"new"}"#),
    );
    status(
        commit(&lock(root), Kind::Renew, &change, || {
            panic!("renew must prove marker ownership")
        }),
        Status::Failed,
    );
    change.markers.insert("a".into(), "owner1".into());
    let path = marker_path(root, "a");
    assert_eq!(
        path.file_name().unwrap(),
        "plugin-auth.json.renew-ca978112ca1bbdca.lock"
    );
    status(
        commit(&lock(root), Kind::Renew, &change, || {
            panic!("missing marker")
        }),
        Status::Changed,
    );
    fs::write(&path, "owner2").unwrap();
    status(
        commit(&lock(root), Kind::Renew, &change, || {
            panic!("replaced marker")
        }),
        Status::Changed,
    );
    fs::write(&path, "owner1").unwrap();
    let called = Cell::new(false);
    status(
        commit(&lock(root), Kind::Renew, &change, || {
            called.set(true);
            Err(Status::Cancelled)
        }),
        Status::Cancelled,
    );
    assert!(called.get());
    assert_eq!(fs::read(root.join(AUTH)).unwrap(), initial);
    assert_eq!(fs::read(root.join(BACKUP)).unwrap(), b"{}");
    let receipt = save(root, Kind::Renew, &change);
    assert!(receipt.previous.is_some() && receipt.version.is_some());
    assert_eq!(fs::read(root.join(BACKUP)).unwrap(), initial);
}

#[test]
fn check_reads_a_good_backup_without_writing_and_recovery_keeps_the_bad_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let good = br#"{"a":{"x":2},"b":{"future":1.00}}"#;
    let bad = b"{\"a\":\"\xff\"}";
    fs::write(root.join(AUTH), bad).unwrap();
    fs::write(root.join(BACKUP), good).unwrap();
    let check = save(root, Kind::Check, &edit("a", Some(r#"{"x":2}"#), None));
    assert!(check.previous.is_none() && check.version.is_none());
    assert_eq!(fs::read(root.join(AUTH)).unwrap(), bad);
    assert_eq!(fs::read(root.join(BACKUP)).unwrap(), good);
    let saved = save(
        root,
        Kind::Set,
        &edit("a", Some(r#"{"x":2}"#), Some(r#"{"x":3}"#)),
    );
    assert!(saved.previous.is_none() && saved.version.is_some());
    assert_eq!(
        fs::read_to_string(root.join(AUTH)).unwrap(),
        "{\n  \"a\": {\"x\":3},\n  \"b\": {\"future\":1.00}\n}\n"
    );
    assert_eq!(fs::read(root.join(BACKUP)).unwrap(), good);
    let copies: Vec<_> = fs::read_dir(root)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("plugin-auth.json.bad-")
        })
        .collect();
    assert_eq!(copies.len(), 1);
    assert_eq!(fs::read(&copies[0]).unwrap(), bad);
}

#[test]
fn two_damaged_copies_fail_closed_and_deletion_never_restores_an_old_backup() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join(AUTH), b"broken primary").unwrap();
    fs::write(root.join(BACKUP), b"broken backup").unwrap();
    let new = edit("new", None, Some("{}"));
    status(
        commit(&lock(root), Kind::Set, &new, || {
            panic!("both copies are damaged")
        }),
        Status::Failed,
    );
    assert_eq!(fs::read(root.join(AUTH)).unwrap(), b"broken primary");
    assert_eq!(fs::read(root.join(BACKUP)).unwrap(), b"broken backup");
    fs::remove_file(root.join(AUTH)).unwrap();
    fs::write(root.join(BACKUP), br#"{"old": {"x":1}}"#).unwrap();
    save(root, Kind::Set, &new);
    assert_eq!(fs::read(root.join(AUTH)).unwrap(), b"{\n  \"new\": {}\n}\n");
    assert_eq!(fs::read(root.join(BACKUP)).unwrap(), br#"{"old": {"x":1}}"#);
}

#[test]
fn unreadable_primary_and_failed_backup_never_replace_credentials() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let primary = root.join(AUTH);
    let backup = root.join(BACKUP);
    let change = edit("a", None, Some("{}"));
    fs::create_dir(&primary).unwrap();
    fs::write(&backup, b"{}").unwrap();
    status(
        commit(&lock(root), Kind::Set, &change, || {
            panic!("a read failure must stop before claim")
        }),
        Status::Failed,
    );
    assert!(primary.is_dir());
    assert_eq!(fs::read(&backup).unwrap(), b"{}");

    fs::remove_dir(&primary).unwrap();
    fs::remove_file(&backup).unwrap();
    fs::write(&primary, b"{ }\n").unwrap();
    fs::create_dir(&backup).unwrap();
    status(
        commit(&lock(root), Kind::Set, &change, || Ok(())),
        Status::Failed,
    );
    assert_eq!(fs::read(&primary).unwrap(), b"{ }\n");
    assert!(backup.is_dir());
}

#[test]
fn an_identical_relogin_preserves_file_bytes_and_forces_a_new_version() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let path = root.join(AUTH);
    let bytes = br#"{ "a" : {"type" : "api", "key":"synthetic"} }"#;
    fs::write(&path, bytes).unwrap();
    fs::write(root.join(BACKUP), b"{ }\n").unwrap();
    let before = set_mtime(&path, SystemTime::now() + Duration::from_secs(12));
    let row = r#"{"type":"api","key":"synthetic"}"#;
    let mut change = edit("a", Some(row), Some(row));
    let ordinary = save(root, Kind::Set, &change);
    assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), before);
    change.reconnect = true;
    let reconnect = save(root, Kind::Login, &change);
    let actual = reconnect.version.expect("new version");
    let old = reconnect.previous.expect("old version");
    assert_eq!(ordinary.version.unwrap().modified, old.modified);
    assert!(fs::metadata(&path).unwrap().modified().unwrap() > before);
    let guard = lock(root);
    assert!(!guard.matches_version(&old));
    assert!(guard.matches_version(&actual));
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert_eq!(fs::read(root.join(BACKUP)).unwrap(), b"{ }\n");
}

#[test]
fn late_rotation_rejects_downgrade() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let prior = r#"{"type":"oauth","access":"old","refresh":"ref","accountId":"a","uid":"u1"}"#;
    let initial = format!(r#"{{"seed":{prior}}}"#);
    fs::write(root.join(AUTH), &initial).unwrap();
    let version = file_version(&fs::metadata(root.join(AUTH)).unwrap()).unwrap();
    for bad in [
        r#"{"type":"oauth","access":"next","accountId":"a","uid":"u1"}"#,
        r#"{"type":"oauth","access":"next","refresh":"","accountId":"a","uid":"u1"}"#,
        r#"{"type":"oauth","access":"","refresh":"rot","accountId":"a","uid":"u1"}"#,
        r#"{"type":"api","key":"secret"}"#,
    ] {
        let mut change = edit("seed", Some(prior), Some(bad));
        change.observed = Some(version.clone());
        status(
            commit(&lock(root), Kind::Late, &change, || {
                panic!("downgrade reached claim")
            }),
            Status::Changed,
        );
        assert_eq!(fs::read_to_string(root.join(AUTH)).unwrap(), initial);
    }
}

#[test]
fn late_rotation_rejects_identity_change() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let prior = r#"{"type":"oauth","access":"old","refresh":"ref","accountId":"a","email":"a@e","uid":"u1","__moepieSeat":"s1","metadata":{"email":"m@e","accountId":"ma","uid":"mu1"}}"#;
    let initial = format!(r#"{{"seed":{prior}}}"#);
    fs::write(root.join(AUTH), &initial).unwrap();
    let version = file_version(&fs::metadata(root.join(AUTH)).unwrap()).unwrap();
    for bad in [
        r#"{"type":"oauth","access":"next","refresh":"rot","accountId":"b","email":"a@e","uid":"u1","__moepieSeat":"s1","metadata":{"email":"m@e","accountId":"ma","uid":"mu1"}}"#,
        r#"{"type":"oauth","access":"next","refresh":"rot","accountId":"a","email":"b@e","uid":"u1","__moepieSeat":"s1","metadata":{"email":"m@e","accountId":"ma","uid":"mu1"}}"#,
        r#"{"type":"oauth","access":"next","refresh":"rot","accountId":"a","email":"a@e","uid":"u2","__moepieSeat":"s1","metadata":{"email":"m@e","accountId":"ma","uid":"mu1"}}"#,
        r#"{"type":"oauth","access":"next","refresh":"rot","accountId":"a","email":"a@e","uid":"u1","__moepieSeat":"s2","metadata":{"email":"m@e","accountId":"ma","uid":"mu1"}}"#,
        r#"{"type":"oauth","access":"next","refresh":"rot","accountId":"a","email":"a@e","uid":"u1","__moepieSeat":"s1","metadata":{"email":"x@e","accountId":"ma","uid":"mu1"}}"#,
        r#"{"type":"oauth","access":"next","refresh":"rot","accountId":"a","email":"a@e","uid":"u1","__moepieSeat":"s1","metadata":{"email":"m@e","accountId":"mb","uid":"mu1"}}"#,
        r#"{"type":"oauth","access":"next","refresh":"rot","accountId":"a","email":"a@e","uid":"u1","__moepieSeat":"s1","metadata":{"email":"m@e","accountId":"ma","uid":"mu2"}}"#,
    ] {
        let mut change = edit("seed", Some(prior), Some(bad));
        change.observed = Some(version.clone());
        status(
            commit(&lock(root), Kind::Late, &change, || {
                panic!("identity change reached claim")
            }),
            Status::Changed,
        );
        assert_eq!(fs::read_to_string(root.join(AUTH)).unwrap(), initial);
    }
}

#[test]
fn late_rotation_rejects_package_reassignment() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let prior = r#"{"type":"oauth","access":"old","refresh":"ref","__moepiePackage":"owner"}"#;
    let initial = format!(r#"{{"seed":{prior}}}"#);
    fs::write(root.join(AUTH), &initial).unwrap();
    let version = file_version(&fs::metadata(root.join(AUTH)).unwrap()).unwrap();
    for body in [
        r#"{"type":"oauth","access":"new","refresh":"rot","__moepiePackage":"other"}"#,
        r#"{"type":"oauth","access":"new","refresh":"rot"}"#,
    ] {
        let mut change = edit("seed", Some(prior), Some(body));
        change.observed = Some(version.clone());
        status(
            commit(&lock(root), Kind::Late, &change, || {
                panic!("package change reached claim")
            }),
            Status::Changed,
        );
        assert_eq!(fs::read_to_string(root.join(AUTH)).unwrap(), initial);
    }
}

#[test]
fn late_with_stale_observed_version_is_rejected_under_lock() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let path = root.join(AUTH);
    let prior = r#"{"type":"oauth","access":"old","refresh":"ref","accountId":"a"}"#;
    let initial = format!(r#"{{"seed":{prior}}}"#);
    fs::write(&path, &initial).unwrap();
    let old = file_version(&fs::metadata(&path).unwrap()).unwrap();
    // Same-byte re-login advances the file version without changing bytes.
    let mut relogin = edit("seed", Some(prior), Some(prior));
    relogin.reconnect = true;
    let renewed = save(root, Kind::Login, &relogin).version.unwrap();
    assert!(old != renewed);
    let mut stale = edit(
        "seed",
        Some(prior),
        Some(r#"{"type":"oauth","access":"stale","refresh":"stale-ref","accountId":"a"}"#),
    );
    stale.observed = Some(old);
    status(
        commit(&lock(root), Kind::Late, &stale, || {
            panic!("stale late rotation reached claim after same-byte re-login")
        }),
        Status::Changed,
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), initial);
    // Matching current observed version succeeds.
    stale.observed = Some(renewed);
    save(root, Kind::Late, &stale);
    assert!(fs::read_to_string(&path).unwrap().contains("stale-ref"));
}
