use moepie_core::gateway_settings::GatewaySettings;
use moepie_server::listen::{
    Place, Problem,
    advertise::{Invalid, PublicUrl, hosts, in_container, public, urls},
    bind,
    interfaces::{self, Interface, Network},
    same,
};
use std::{fs, net::SocketAddr};

fn settings(port: u16, lan: bool) -> GatewaySettings {
    GatewaySettings {
        port,
        lan,
        ..Default::default()
    }
}
async fn first(env: &str, settings: &GatewaySettings) -> String {
    let place = Place::new(env, Some(settings)).unwrap();
    place.addresses().await.unwrap()[0].to_string()
}

#[tokio::test]
async fn sharing_never_widens_a_named_address() {
    let shared = settings(0, true);
    assert_eq!(first("127.0.0.1:4555", &shared).await, "127.0.0.1:4555");
    assert_eq!(first("100.64.0.1:4555", &shared).await, "100.64.0.1:4555");
    for all in ["0.0.0.0:4555", "[::]:4555", ":4555"] {
        for lan in [true, false] {
            assert_eq!(first(all, &settings(0, lan)).await, "[::]:4555", "{all}");
        }
    }
    assert_eq!(first("", &shared).await, "[::]:3425");
    assert_eq!(first("", &settings(4000, false)).await, "127.0.0.1:4000");
    // Ports the settings would refuse, and settings that can't be read.
    assert_eq!(first("", &settings(80, false)).await, "127.0.0.1:3425");
    let unread = Place::new("", None).unwrap();
    assert_eq!(
        unread.addresses().await.unwrap(),
        ["127.0.0.1:3425".parse().unwrap()]
    );
    // Every interface falls back to IPv4 alone.
    let all = Place::new(":4555", None)
        .unwrap()
        .addresses()
        .await
        .unwrap();
    assert_eq!(
        all,
        [
            "[::]:4555".parse().unwrap(),
            "0.0.0.0:4555".parse().unwrap()
        ]
    );
    let name = first("localhost:4555", &shared).await;
    assert_eq!(name, "127.0.0.1:4555");
}

#[tokio::test]
async fn a_mapped_wildcard_offers_the_interfaces() {
    let place = Place::new("[::ffff:0.0.0.0]:4555", None).unwrap();
    let all = Place::new(":4555", None).unwrap();
    assert_eq!(place.local_url(), "http://127.0.0.1:4555");
    assert_eq!(place.addresses().await, all.addresses().await);
    assert_eq!(
        urls(&place, None, &lan(&["10.0.0.4"]), true),
        ["https://10.0.0.4:4555"]
    );
    let pinned = Place::new("[::ffff:10.0.0.4]:4555", None).unwrap();
    assert_eq!(
        pinned.addresses().await.unwrap()[0].to_string(),
        "10.0.0.4:4555"
    );
}

#[test]
fn localhost_is_case_insensitive() {
    let place = Place::new("LoCalHost:4555", None).unwrap();
    assert!(!place.serves_others());
    assert!(urls(&place, None, &lan(&["10.0.0.4"]), false).is_empty());
}

#[test]
fn a_malformed_address_is_refused() {
    for bad in [
        "127.0.0.1",
        "3425",
        "127.0.0.1:",
        "127.0.0.1:http",
        "127.0.0.1:65536",
        "::1:3425",
        "[::1:3425",
        "http://127.0.0.1:3425",
        "a b:1",
        "127.0.0.1:+80",
    ] {
        let place = Place::new(bad, None);
        assert!(place == Err(Problem::Address), "{bad}: {place:?}");
    }
    assert_eq!(Place::new("[::1]:3425", None).unwrap().port(), 3425);
}

#[test]
fn others_are_served_once_shared_or_on_the_network() {
    let reached = |env: &str, lan| {
        Place::new(env, Some(&settings(0, lan)))
            .unwrap()
            .serves_others()
    };
    for (env, lan, want) in [
        ("", false, false),
        ("", true, true),
        ("127.0.0.1:1", false, false),
        ("127.0.0.1:1", true, true),
        ("localhost:1", false, false),
        ("[::1]:1", false, false),
        ("0.0.0.0:1", false, true),
        (":1", false, true),
        ("192.168.1.5:1", false, true),
        ("nas.local:1", false, true),
    ] {
        assert_eq!(reached(env, lan), want, "{env:?} {lan}");
    }
}

#[test]
fn agents_here_use_loopback() {
    for (env, want) in [
        ("0.0.0.0:3499", "http://127.0.0.1:3499"),
        ("[::]:3499", "http://127.0.0.1:3499"),
        ("", "http://127.0.0.1:3425"),
        ("[::1]:3499", "http://[::1]:3499"),
        ("192.168.1.5:3499", "http://192.168.1.5:3499"),
    ] {
        assert_eq!(Place::new(env, None).unwrap().local_url(), want);
    }
}

#[test]
fn a_socket_is_compared_by_place() {
    for (at, wanted, want) in [
        ("127.0.0.1:3425", "127.0.0.1:3425", true),
        ("127.0.0.1:3425", "127.0.0.1:3426", false),
        ("[::]:3425", "0.0.0.0:3425", true),
        ("0.0.0.0:3425", "[::]:3425", true),
        ("0.0.0.0:3425", "127.0.0.1:3425", false),
        ("127.0.0.1:3425", "0.0.0.0:3425", false),
        ("[::ffff:127.0.0.1]:3425", "127.0.0.1:3425", true),
    ] {
        let wanted: [SocketAddr; 1] = [wanted.parse().unwrap()];
        assert_eq!(same(at.parse().unwrap(), &wanted), want, "{at} {wanted:?}");
    }
    assert!(!same("127.0.0.1:1".parse().unwrap(), &[]));
}

#[test]
fn failures_say_what_to_do() {
    let one = bind(&["127.0.0.1:0".parse().unwrap()], false).unwrap();
    let at = one.local_addr().unwrap();
    // A port in use is final, even with another address to try.
    let spare = "127.0.0.1:0".parse().unwrap();
    assert_eq!(
        bind(&[at, spare], false).unwrap_err(),
        Problem::Taken(at.port())
    );
    // TEST-NET-1 is on no computer. The next address is tried.
    let foreign: SocketAddr = "192.0.2.10:0".parse().unwrap();
    let problem = bind(&[foreign], false).unwrap_err();
    assert_eq!(
        problem.to_string(),
        "192.0.2.10 is not an address of this computer"
    );
    let next = bind(&[foreign, spare], false).unwrap();
    assert!(next.local_addr().unwrap().ip().is_loopback());
    assert_eq!(bind(&[], false).unwrap_err(), Problem::Address);
}

fn lan(addresses: &[&str]) -> Vec<Interface> {
    let addresses = addresses
        .iter()
        .map(|a| Network {
            address: a.parse().unwrap(),
            bits: 24,
        })
        .collect();
    vec![Interface {
        name: "Ethernet".into(),
        up: true,
        loopback: false,
        addresses,
    }]
}

#[test]
fn home_addresses_come_before_public_ones() {
    let mut all = lan(&[
        "203.236.50.70",
        "10.77.70.2",
        "100.64.0.1",
        "198.18.0.1",
        "8.8.4.4",
        "169.254.3.4",
        "127.0.0.2",
        "fe80::1",
        "2001:db8::5",
        "192.168.110.23",
        "198.19.255.1",
        "172.16.0.9",
    ]);
    let mut down = lan(&["10.0.0.1"]);
    down[0].up = false;
    let mut loopback = lan(&["10.0.0.2"]);
    loopback[0].loopback = true;
    all.extend(down);
    all.extend(loopback);
    let want = [
        "10.77.70.2",
        "192.168.110.23",
        "172.16.0.9",
        "100.64.0.1",
        "203.236.50.70",
        "8.8.4.4",
    ];
    let found: Vec<_> = hosts(&all).iter().map(ToString::to_string).collect();
    assert_eq!(found, want);
    let place = Place::new("", Some(&settings(0, true))).unwrap();
    let offered = urls(&place, None, &all, false);
    assert_eq!(offered[0], "http://10.77.70.2:3425");
    assert_eq!(offered.len(), want.len());
    for (ip, want) in [
        ("198.18.0.1", false),
        ("100.64.0.1", false),
        ("100.128.0.1", true),
        ("8.8.8.8", true),
        ("255.255.255.255", false),
        ("fd00::1", false),
        ("2606:4700::1", true),
        ("::ffff:10.0.0.1", false),
    ] {
        assert_eq!(public(ip.parse().unwrap()), want, "{ip}");
    }
}

#[test]
fn a_named_address_is_the_only_one_offered() {
    let all = lan(&["10.77.70.2"]);
    let offered = |env, tls| {
        urls(
            &Place::new(env, Some(&settings(0, true))).unwrap(),
            None,
            &all,
            tls,
        )
    };
    assert!(offered("127.0.0.1:4555", false).is_empty());
    assert!(offered("localhost:4555", false).is_empty());
    assert_eq!(
        offered("100.64.0.1:4555", false),
        ["http://100.64.0.1:4555"]
    );
    assert_eq!(
        offered("100.64.0.1:4555", true),
        ["https://100.64.0.1:4555"]
    );
    assert_eq!(offered("0.0.0.0:4555", true), ["https://10.77.70.2:4555"]);
}

#[test]
fn the_public_url_comes_first() {
    let place = Place::new("0.0.0.0:3425", None).unwrap();
    for (text, tls, want, host) in [
        (
            "http://192.168.1.20:3425",
            false,
            "http://192.168.1.20:3425",
            "192.168.1.20",
        ),
        (
            "https://nas.example.com/magpie/",
            false,
            "https://nas.example.com/magpie",
            "nas.example.com",
        ),
        (
            " nas.local:13425 ",
            false,
            "http://nas.local:13425",
            "nas.local",
        ),
        (
            "relay.example:3425",
            true,
            "https://relay.example:3425",
            "relay.example",
        ),
        (
            "http://relay.example",
            true,
            "http://relay.example",
            "relay.example",
        ),
        (
            "http://[fd00::20]:13425",
            false,
            "http://[fd00::20]:13425",
            "fd00::20",
        ),
    ] {
        let url = PublicUrl::parse(text, tls).unwrap().unwrap();
        assert_eq!((url.as_str(), url.host()), (want, host));
        assert_eq!(urls(&place, Some(&url), &lan(&["10.0.0.1"]), tls), [want]);
    }
    assert_eq!(PublicUrl::parse("  ", false), Ok(None));
    for bad in [
        "http://",
        "ftp://nas.local",
        "http://nas.local?q=1",
        "http://nas.local/#x",
        "http://user@nas.local",
        "http://@nas.local",
        "http://nas.local:99999",
        "http://a b",
        "/path",
    ] {
        assert_eq!(PublicUrl::parse(bad, false), Err(Invalid), "{bad}");
    }
}

#[test]
fn containers_are_known_by_their_marks() {
    for (file, body, want) in [
        ("", "", false),
        ("proc/1/cgroup", "0::/init.scope\n", false),
        (".dockerenv", "", true),
        ("run/.containerenv", "", true),
        ("proc/1/cgroup", "12:pids:/docker/4f1c\n", true),
        ("proc/1/cgroup", "0::/kubepods/besteffort/pod1\n", true),
    ] {
        let root = tempfile::tempdir().unwrap();
        if !file.is_empty() {
            let path = root.path().join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, body).unwrap();
        }
        assert_eq!(in_container(root.path()), want, "{file} {body}");
    }
}

/// The real system, read only.
#[test]
fn this_computer_has_a_loopback_interface() {
    let all = interfaces::read().unwrap();
    let ip = "127.0.0.1".parse().unwrap();
    let found = all
        .iter()
        .find(|i| i.addresses.iter().any(|n| n.address == ip))
        .expect("no 127.0.0.1");
    assert!(found.up && found.loopback, "{found:?}");
    let own = found.addresses.iter().find(|n| n.address == ip).unwrap();
    assert!(own.contains("127.8.9.1".parse().unwrap()), "{own:?}");
    assert!(interfaces::own(&all).contains(&ip));
    assert!(!hosts(&all).contains(&"127.0.0.1".parse().unwrap()));
}
