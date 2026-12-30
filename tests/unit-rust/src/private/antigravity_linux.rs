use super::{Error, OsStr, session_address, uses_wsl_files};

#[test]
fn empty_bus_address_uses_the_default_socket_and_explicit_errors_stay_errors() {
    let default = || Ok("unix:path=/fixture/default/bus".parse().unwrap());
    for configured in [None, Some(OsStr::new(""))] {
        let (address, implicit) = session_address(configured, default).unwrap();
        assert!(implicit);
        assert_eq!(address.to_string(), "unix:path=/fixture/default/bus");
    }
    let unavailable = || Err(Error::Storage);
    let (address, implicit) =
        session_address(Some(OsStr::new("unix:path=/fixture/explicit")), unavailable).unwrap();
    assert!(!implicit);
    assert_eq!(address.to_string(), "unix:path=/fixture/explicit");
    assert!(matches!(
        session_address(Some(OsStr::new("not-an-address")), default),
        Err(Error::Storage)
    ));
    assert!(matches!(
        session_address(Some(OsStr::new("")), unavailable),
        Err(Error::Storage)
    ));
}

#[test]
fn legacy_wsl_markers_select_files_without_a_bus_probe() {
    let empty = Some(OsStr::new(""));
    assert!(!uses_wsl_files(empty, empty, false));
    assert!(uses_wsl_files(
        Some(OsStr::new("fixture-distro")),
        None,
        false
    ));
    assert!(uses_wsl_files(
        None,
        Some(OsStr::new("fixture-interop")),
        false
    ));
    assert!(uses_wsl_files(None, None, true));
}

#[tokio::test]
#[ignore = "GitHub-hosted Linux only, on a private bus and temporary login keyring"]
async fn github_temporary_secret_service() {
    use super::{EncryptionType, Location, Platform, SecretService, Slot};
    use std::{env, path::PathBuf};

    assert_eq!(env::var("GITHUB_ACTIONS").as_deref(), Ok("true"));
    assert_eq!(
        env::var("RUNNER_ENVIRONMENT").as_deref(),
        Ok("github-hosted")
    );
    let home = PathBuf::from(env::var_os("HOME").unwrap());
    let root = PathBuf::from(env::var_os("RUNNER_TEMP").unwrap());
    assert!(root.is_absolute() && home.parent() == Some(root.as_path()));
    assert!(
        home.file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("moepie-ci-")
    );
    assert_eq!(
        env::var("DBUS_SESSION_BUS_ADDRESS").unwrap(),
        format!("unix:path={}/bus", home.display())
    );
    let location = Location::system(&home).await.unwrap();
    assert!(location.platform == Some(Platform::Linux));
    let entry = &location.entry;
    let slot = Slot::Unified;
    let first = b"{\"fixture\":true}";
    let second = b"{\"fixture\":true}\n";
    // A second session checks the actual Secret Service item independently.
    let service = SecretService::connect(EncryptionType::Dh).await.unwrap();
    let verify = async |expected: Option<&[u8]>| {
        let attrs = [("service", "gemini"), ("username", "antigravity-unified")];
        let found = service.search_items(attrs.into()).await.unwrap();
        assert!(found.locked.is_empty());
        assert_eq!(found.unlocked.len(), usize::from(expected.is_some()));
        if let Some(bytes) = expected {
            assert!(
                found.unlocked[0]
                    .item_path
                    .as_str()
                    .starts_with("/org/freedesktop/secrets/collection/login/")
            );
            assert_eq!(found.unlocked[0].get_secret().await.unwrap(), bytes);
        }
        let actual = entry.read(slot).await.unwrap();
        assert_eq!(actual.as_ref().map(|s| s.0.as_slice()), expected);
        for item in [Slot::Legacy, Slot::Unified] {
            assert!(!home.join(item.file()).try_exists().unwrap());
        }
    };
    verify(None).await;
    entry.change(slot, None, Some(first)).await.unwrap();
    verify(Some(first)).await;
    assert_eq!(
        entry.change(slot, Some(second), Some(second)).await,
        Err(Error::Conflict)
    );
    verify(Some(first)).await;
    entry.change(slot, Some(first), Some(second)).await.unwrap();
    verify(Some(second)).await;
    entry.change(slot, Some(second), None).await.unwrap();
    verify(None).await;
}
