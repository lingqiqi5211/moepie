#![cfg(unix)]

use super::*;
use serde_json::{Value, json};
use std::{os::unix::fs::symlink, time::Duration};

fn auth(token: &str) -> String {
    json!({
        "auth_mode": "chatgpt",
        "tokens": {
            "account_id": "ws-one",
            "id_token": "x.eyJlbWFpbCI6ImFAZXhhbXBsZS5pbnZhbGlkIn0.x",
            "access_token": token,
            "refresh_token": format!("rotate-{token}")
        }
    })
    .to_string()
}

fn finish_with_bookmark(edit: impl FnOnce(&Path, &Path, Value), expected: Result<(), Error>) {
    let now = Timestamp::UNIX_EPOCH;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let primary = root.join(".codex");
    fs::create_dir(&primary).unwrap();
    fs::write(
        primary.join("config.toml"),
        "cli_auth_credentials_store='auto'",
    )
    .unwrap();
    let fallback = primary.join("auth.json");
    let old = auth("old");
    let fresh = auth("fresh");
    fs::write(&fallback, &old).unwrap();
    let installed = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/unit-rust/tests/codex_signin/security-fixture.sh");
    let program = root.join("security");
    symlink(installed, &program).unwrap();
    let backend =
        Security::fixture(&program, Duration::from_secs(5), Duration::from_secs(3)).unwrap();
    let local = Codex::isolated(&root, primary, Some(backend));
    let before = local.capture(&root, now, true).unwrap();
    let written = local
        .replace(&before.entries[0], Some(fresh.as_bytes()), now)
        .unwrap();
    let key = AccountKey {
        provider: ID.into(),
        id: "one".into(),
    };
    let valid = json!([{
        "id": key.id, "agent": ID, "user": "synthetic", "home": "",
        "auth": serde_json::from_str::<Value>(&fresh).unwrap()
    }]);
    let primary_bookmarks = root.join("logins.json");
    fs::write(&primary_bookmarks, valid.to_string()).unwrap();
    fs::write(root.join("logins.json.bak"), valid.to_string()).unwrap();
    // All scenarios change the synthetic file before the first read in finish_write.
    edit(&root, &primary_bookmarks, valid);
    let expected_bookmarks = fs::read(&primary_bookmarks).ok();
    let calls = root.join("calls");
    let before_finish = fs::read_to_string(&calls).unwrap();
    let result = local.finish_write(
        written,
        (&root, &before),
        now,
        Some(CommittedBookmark::Updated {
            key: &key,
            home: None,
        }),
    );
    let reached_keychain = fs::read_to_string(calls).unwrap() != before_finish;
    let expect_keychain = expected.is_ok();
    assert_eq!((result, reached_keychain), (expected, expect_keychain));
    assert_eq!(fs::read(&primary_bookmarks).ok(), expected_bookmarks);
    assert_eq!(fs::read_to_string(root.join("item")).unwrap(), fresh);
    if expect_keychain {
        assert!(!fallback.exists());
    } else {
        assert_eq!(fs::read_to_string(fallback).unwrap(), old);
    }
}

#[test]
fn finish_write_rechecks_a_valid_committed_bookmark() {
    finish_with_bookmark(|_, _, _| {}, Ok(()));
}

#[test]
fn finish_write_rejects_a_bookmark_moved_before_the_first_read() {
    finish_with_bookmark(
        |root, path, mut rows| {
            rows[0]["home"] = json!(root.join("unrelated"));
            fs::write(path, rows.to_string()).unwrap();
        },
        Err(Error::Conflict),
    );
}

#[test]
fn finish_write_rejects_a_duplicate_seat_before_the_first_read() {
    finish_with_bookmark(
        |_, path, mut rows| {
            let mut duplicate = rows[0].clone();
            duplicate["id"] = json!("two");
            duplicate["user"] = json!("duplicate synthetic");
            rows.as_array_mut().unwrap().push(duplicate);
            fs::write(path, rows.to_string()).unwrap();
        },
        Err(Error::Conflict),
    );
}

#[test]
fn finish_write_rejects_a_bookmark_deleted_before_the_first_read() {
    finish_with_bookmark(
        |_, path, _| fs::remove_file(path).unwrap(),
        Err(Error::Conflict),
    );
}

#[test]
fn finish_write_rejects_a_bad_primary_despite_a_valid_backup() {
    finish_with_bookmark(
        |_, path, _| fs::write(path, "{").unwrap(),
        Err(Error::Storage),
    );
}
