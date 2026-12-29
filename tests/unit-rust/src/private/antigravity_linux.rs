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
