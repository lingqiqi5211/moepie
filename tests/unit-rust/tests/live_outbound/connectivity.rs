use super::*;
use nix::{ifaddrs::InterfaceAddress, net::if_::InterfaceFlags as Flags};

fn entry(flags: Flags, address: &str) -> InterfaceAddress {
    InterfaceAddress {
        interface_name: "test0".into(),
        flags,
        address: Some(address.parse::<std::net::SocketAddr>().unwrap().into()),
        netmask: None,
        broadcast: None,
        destination: None,
    }
}

#[test]
fn connectivity_requires_a_running_link_but_listeners_keep_up_addresses() {
    let up = Flags::IFF_UP;
    let running = Flags::IFF_RUNNING;
    let active = up | running;
    let lan = "192.168.2.3:0";
    let listener = unix_interfaces(std::iter::once(entry(up, lan)));
    assert!(listener[0].up);
    assert_eq!(
        crate::listen::advertise::hosts(&listener),
        [std::net::Ipv4Addr::new(192, 168, 2, 3)]
    );
    for (flags, address, online) in [
        (up, lan, false),
        (running, lan, false),
        (active, lan, true),
        (active | Flags::IFF_LOOPBACK, lan, false),
        (active, "127.0.0.1:0", false),
        (active, "169.254.2.3:0", false),
        (active, "255.255.255.255:0", false),
        (active, "[fe80::1]:0", false),
        (active, "[fd00::1]:0", true),
        (active, "[::]:0", false),
        (active, "[ff02::1]:0", false),
    ] {
        let interfaces = for_probe(std::iter::once(entry(flags, address)));
        assert_eq!(connected(&interfaces), online, "{flags:?} {address}");
    }
}
