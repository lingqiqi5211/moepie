use super::*;

#[cfg(windows)]
#[path = "windows_acl.rs"]
mod windows_acl;

#[test]
fn service_probe_accepts_only_the_active_host_address() {
    use moepie_server::{
        listen::interfaces::{Interface, Network},
        serve::service_address,
    };
    let own: std::net::SocketAddr = "192.0.2.9:19003".parse().unwrap();
    let mut interface = Interface {
        name: "fake".into(),
        up: true,
        loopback: false,
        addresses: vec![Network {
            address: own.ip(),
            bits: 24,
        }],
    };
    assert!(service_address(own, std::slice::from_ref(&interface)));
    assert!(!service_address(
        "192.0.2.10:19003".parse().unwrap(),
        std::slice::from_ref(&interface)
    ));
    interface.up = false;
    assert!(!service_address(own, &[interface]));
    assert!(service_address("127.0.0.1:19003".parse().unwrap(), &[]));
}

#[test]
fn service_probe_uses_the_private_port_even_if_the_mirror_is_unreadable() {
    use moepie_core::gateway_settings::{GatewayFile, GatewaySettings};
    let dir = TestSandbox::new();
    GatewayFile::create(
        dir.home(),
        GatewaySettings {
            port: 19004,
            ..Default::default()
        },
    )
    .unwrap();
    let public = dir.path("settings.json");
    fs::write(&public, b"{").unwrap();
    let check = || {
        assert_eq!(
            GatewayFile::service_settings(dir.home()).unwrap().port,
            19004
        );
        assert_eq!(serve::service_addr("", dir.home()).unwrap().port(), 19004);
    };
    check();
    #[cfg(unix)]
    {
        fs::remove_file(&public).unwrap();
        std::os::unix::fs::symlink(dir.path("missing"), &public).unwrap();
        check();
    }
}

#[test]
fn invalid_private_service_settings_never_probe_a_fallback_port() {
    use moepie_core::gateway_settings::{Error, GatewayFile};
    let dir = TestSandbox::new();
    fs::create_dir_all(dir.path("v2")).unwrap();
    fs::write(dir.path("settings.json"), br#"{"port":19001}"#).unwrap();
    fs::write(GatewayFile::path(dir.home()), b"{").unwrap();
    assert!(matches!(
        GatewayFile::service_settings(dir.home()),
        Err(Error::Invalid)
    ));
    assert!(serve::service_addr("", dir.home()).is_err());
    assert_eq!(
        serve::service_addr("127.0.0.1:19002", dir.home())
            .unwrap()
            .port(),
        19002
    );
    assert_eq!(fs::read_dir(dir.path("v2")).unwrap().count(), 1);
    #[cfg(unix)]
    {
        let private = GatewayFile::path(dir.home());
        fs::remove_file(&private).unwrap();
        std::os::unix::fs::symlink(dir.path("missing"), private).unwrap();
        assert!(matches!(
            GatewayFile::service_settings(dir.home()),
            Err(Error::Io)
        ));
        assert!(serve::service_addr("", dir.home()).is_err());
    }
}

#[test]
fn service_probe_tolerates_damaged_legacy_settings_without_changing_them() {
    let dir = TestSandbox::new();
    let public = dir.path("settings.json");
    fs::write(&public, b"{").unwrap();
    let probe = |addr| serve::service_addr(addr, dir.home()).unwrap().to_string();
    assert_eq!(probe(""), moepie_server::DEFAULT_ADDR);
    assert_eq!(fs::read(&public).unwrap(), b"{");
    fs::write(&public, br#"{"port":19001}"#).unwrap();
    assert_eq!(probe(""), "127.0.0.1:19001");
    use moepie_core::gateway_settings::{GatewayFile, GatewaySettings};
    GatewayFile::create(
        dir.home(),
        GatewaySettings {
            port: 19004,
            ..Default::default()
        },
    )
    .unwrap();
    fs::write(&public, br#"{"port":19005}"#).unwrap();
    assert_eq!(probe(""), "127.0.0.1:19004");
    assert_eq!(probe("localhost:19002"), "127.0.0.1:19002");
    assert_eq!(probe("192.0.2.9:19003"), "192.0.2.9:19003");
    assert!(serve::service_addr("foreign.example:80", dir.home()).is_err());
}
