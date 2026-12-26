use super::*;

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
fn service_probe_tolerates_damaged_settings_without_changing_them() {
    let dir = TestSandbox::new();
    let public = dir.path("settings.json");
    fs::write(&public, b"{").unwrap();
    let probe = |addr| serve::service_addr(addr, dir.home()).unwrap().to_string();
    assert_eq!(probe(""), moepie_server::DEFAULT_ADDR);
    assert_eq!(fs::read(&public).unwrap(), b"{");
    fs::write(&public, br#"{"port":19001}"#).unwrap();
    assert_eq!(probe(""), "127.0.0.1:19001");
    fs::create_dir_all(dir.path("v2")).unwrap();
    fs::write(dir.path("v2/gateway.json"), b"{").unwrap();
    assert_eq!(probe(""), moepie_server::DEFAULT_ADDR);
    assert_eq!(fs::read_dir(dir.path("v2")).unwrap().count(), 1);
    fs::remove_file(dir.path("v2/gateway.json")).unwrap();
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
