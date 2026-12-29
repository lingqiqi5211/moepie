#![cfg(unix)]
use moepie_core::{
    logins::Secret,
    secrets::{Error, Security},
};
use moepie_unit_tests::TestSandbox;
use std::{fs, os::unix::fs::PermissionsExt, path::Path, time::Duration};

const SCRIPT: &str = r#"#!/bin/sh
printf '%s\n' private-diagnostic >&2
case "$1" in
add-generic-password) [ "$2" = -U ] && [ "$3" = -s ] && [ "$4" = fake ] && [ "$5" = -a ] && [ "$6" = row ] && [ "$7" = -w ] && [ "$8" = 'private-test' ] || exit 1; exit 0;;
find-generic-password|delete-generic-password) [ "$2" = -s ] && [ "$3" = fake ] && [ "$4" = -a ] || exit 1;;
*) exit 1;;
esac
case "$5" in
missing) exit 44;;
locked) exit 36;;
refused) exit 51;;
canceled) exit 128;;
broken) exit 1;;
hang) exec /bin/sleep 30;;
slow) /bin/sleep 1;;
hex) echo '7b2278223a317d'; exit 0;;
plain) echo 'deadbeef'; exit 0;;
nodate) echo 'private'; exit 0;;
esac
if [ "$1" = delete-generic-password ]; then exit 0; fi
if [ "$6" = -w ]; then echo ' {"tokens":{}} '; exit 0; fi
printf '%s\n' 'attributes:' '    "mdat"<timedate>=0x1234 "20261015183257Z"'
"#;
fn fixture(dir: &Path) -> Security {
    let program = dir.join("security");
    fs::write(&program, SCRIPT).unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
    Security::fixture(&program, Duration::from_secs(5), Duration::from_millis(500)).unwrap()
}
#[tokio::test]
async fn fake_security_attributes_json_and_write_commands() {
    let h = TestSandbox::new();
    let k = fixture(h.home());
    assert_eq!(k.find("fake", "slow").await.unwrap().0, br#"{"tokens":{}}"#);
    assert_eq!(k.find("fake", "hex").await.unwrap().0, br#"{"x":1}"#);
    assert_eq!(k.find("fake", "plain").await.unwrap().0, b"deadbeef");
    assert_eq!(
        k.stat("fake", "row").await.unwrap(),
        "0x1234 \"20261015183257Z\""
    );
    assert_eq!(k.stat("fake", "nodate").await, Err(Error::Unavailable));
    k.put("fake", "row", &Secret(b"private-test".to_vec()))
        .await
        .unwrap();
    k.remove("fake", "missing").await.unwrap();
    k.remove("fake", "row").await.unwrap();
    assert_eq!(k.remove("fake", "locked").await, Err(Error::Locked));
    assert_eq!(
        k.put("fake", "bad", &Secret(b"private-test".to_vec()))
            .await,
        Err(Error::Unavailable)
    );
}
#[tokio::test]
async fn fake_security_exits_and_deadlines_are_distinct_and_redacted() {
    let h = TestSandbox::new();
    let k = fixture(h.home());
    for (account, expected) in [
        ("missing", Error::Missing),
        ("refused", Error::Refused),
        ("canceled", Error::Refused),
        ("locked", Error::Locked),
        ("broken", Error::Unavailable),
    ] {
        let e = k.find("fake", account).await.err().unwrap();
        assert_eq!(e, expected);
        assert!(!format!("{e} {e:?}").contains("private"));
        assert_eq!(k.stat("fake", account).await, Err(expected));
    }
    assert_eq!(k.stat("fake", "slow").await, Err(Error::Timeout));
    let fast = Security::fixture(
        &h.path("security"),
        Duration::from_millis(250),
        Duration::from_secs(5),
    )
    .unwrap();
    assert_eq!(fast.find("fake", "hang").await.err(), Some(Error::Timeout));
    assert!(Security::fixture(Path::new("security"), Duration::ZERO, Duration::ZERO).is_err());
    assert_eq!(k.find("", "row").await.err(), Some(Error::Unavailable));
}

#[cfg(target_os = "macos")]
#[tokio::test]
#[ignore = "GitHub-hosted macOS only, with an isolated temporary keychain"]
async fn github_temporary_keychain() {
    use moepie_core::accounts::antigravity::{Entry, Slot};

    assert_eq!(std::env::var("GITHUB_ACTIONS").as_deref(), Ok("true"));
    assert_eq!(
        std::env::var("RUNNER_ENVIRONMENT").as_deref(),
        Ok("github-hosted")
    );
    let h = TestSandbox::new();
    let path = h.path("fixture.keychain-db");
    assert!(!path.exists());
    let limit = Duration::from_secs(15);
    let command = || h.command("/usr/bin/security");
    let create = command()
        .args(["create-keychain", "-p", "temporary-test"])
        .arg(&path)
        .output(limit)
        .await
        .unwrap();
    assert!(create.status.success());
    let result = async {
        let unlock = command()
            .args(["unlock-keychain", "-p", "temporary-test"])
            .arg(&path)
            .output(limit)
            .await
            .ok()?;
        if !unlock.status.success() {
            return None;
        }
        let k = Security::isolated(&path).ok()?;
        k.put("fixture", "row", &Secret(b"dummy".to_vec()))
            .await
            .ok()?;
        let token = k.find("fixture", "row").await.ok()?;
        let date = k.stat("fixture", "row").await.ok()?;
        k.remove("fixture", "row").await.ok()?;
        let slot = Slot::Unified;
        let first = b"go-keyring-base64:e30=";
        let exact = b"go-keyring-base64:e30=\n";
        k.change(slot, None, Some(first)).await.ok()?;
        k.change(slot, Some(first), Some(exact)).await.ok()?;
        let readback = k.read(slot).await.ok()??;
        k.change(slot, Some(exact), None).await.ok()?;
        Some(
            token.0 == b"dummy"
                && !date.is_empty()
                && k.find("fixture", "row").await.err() == Some(Error::Missing)
                && readback.0 == exact
                && k.read(slot).await.ok()?.is_none(),
        )
    }
    .await;
    let deleted = command()
        .arg("delete-keychain")
        .arg(&path)
        .output(limit)
        .await
        .unwrap();
    assert!(deleted.status.success());
    assert_eq!(result, Some(true));
}
