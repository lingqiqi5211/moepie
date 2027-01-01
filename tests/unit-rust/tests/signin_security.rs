#![cfg(unix)]
use moepie_core::{
    logins::Secret,
    secrets::{Error, Security},
};
use moepie_unit_tests::TestSandbox;
use std::{fs, os::unix::fs::PermissionsExt, path::Path, time::Duration};

#[path = "signin_security/write.rs"]
mod write;

const SCRIPT: &str = r#"#!/bin/sh
printf '%s\n' private-diagnostic >&2
case "$1" in
-i) [ "$#" = 1 ] || exit 1; IFS= read -r line; [ "$line" = 'add-generic-password -U -s fake -a row -w private-test' ] || exit 1; exit 0;;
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
    let path = h.path("fixture 临时.keychain-db");
    assert!(!path.exists());
    let limit = Duration::from_secs(15);
    let command = || h.command("/usr/bin/security");
    let configuration = async |sandbox: bool, query: &str| {
        let (scope, tool) = if sandbox {
            ("sandbox", command())
        } else {
            (
                "inherited",
                moepie_core::proc::Command::new("/usr/bin/security"),
            )
        };
        let out = tool
            .arg(query)
            .output(limit)
            .await
            .unwrap_or_else(|_| panic!("cannot run {scope} {query}"));
        // An empty HOME need not have a default keychain.
        assert!(
            out.status.code().is_some() && (query == "default-keychain" || out.status.success()),
            "cannot read {scope} {query}"
        );
        (out.status, out.stdout)
    };
    let mut original = Vec::new();
    for query in ["list-keychains", "default-keychain"] {
        original.push((query, configuration(false, query).await));
        let _ = configuration(true, query).await;
    }
    let access = || async {
        let out = command()
            .args(["dump-keychain", "-a"])
            .arg(&path)
            .output(limit)
            .await
            .ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        out.status.success().then(|| {
            [
                "applications (1):",
                "/usr/bin/security (OK)",
                "applications: <null>",
                "applications (0):",
            ]
            .map(|entry| text.matches(entry).count())
        })
    };
    let result = async {
        let create = command()
            .args(["create-keychain", "-p", "temporary-test"])
            .arg(&path)
            .output(limit)
            .await
            .ok()?;
        if !create.status.success() {
            return None;
        }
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
        let empty = access().await?;
        k.put("fixture", "row", &Secret(b"dummy".to_vec()))
            .await
            .ok()?;
        let token = k.find("fixture", "row").await.ok()?;
        let date = k.stat("fixture", "row").await.ok()?;
        let before = access().await?;
        let long = |word: &str| {
            Secret(
                serde_json::json!({"test":word.repeat(1500)})
                    .to_string()
                    .into_bytes(),
            )
        };
        let first_long = long("合成值");
        let next_long = long("新建\\\"");
        k.put("fixture", "row", &first_long).await.ok()?;
        if before[1] != empty[1] + 1
            || access().await? != before
            || k.find("fixture", "row").await.ok()?.0 != first_long.0
        {
            return Some(false);
        }
        k.put("fixture", "测试", &next_long).await.ok()?;
        let both = access().await?;
        if (0..4).any(|i| both[i] + empty[i] != 2 * before[i])
            || k.find("fixture", "测试").await.ok()?.0 != next_long.0
            || k.find("fixture", "row").await.ok()?.0 != first_long.0
        {
            return Some(false);
        }
        k.remove("fixture", "测试").await.ok()?;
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
    if path.exists() {
        let deleted = command()
            .arg("delete-keychain")
            .arg(&path)
            .output(limit)
            .await
            .unwrap();
        assert!(deleted.status.success() && !path.exists());
    }
    // The sandbox may also list its login keychain. Match the ASCII part of
    // the fixture path even when security escapes the rest of the filename.
    let folder = h.home().file_name().unwrap().as_encoded_bytes();
    let marker = [folder, b"/fixture"].concat();
    for (query, inherited) in original {
        assert!(
            configuration(false, query).await == inherited,
            "inherited {query} changed"
        );
        let (_, output) = configuration(true, query).await;
        assert!(
            !output.windows(marker.len()).any(|part| part == marker),
            "sandbox {query} contains the temporary keychain"
        );
    }
    assert_eq!(result, Some(true));
}
