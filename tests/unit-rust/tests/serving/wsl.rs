use crate::support::*;
use moepie_server::{
    listen::interfaces::{Interface, Network, on_link},
    wsl::{Kind, Look, Seen, Vias, lets_in, networks, parse_vias, wanted},
};
use std::{
    io,
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    net::{TcpSocket, TcpStream},
    time::{sleep, timeout},
};

fn ip(text: &str) -> IpAddr {
    text.parse().unwrap()
}
fn net(address: &str, bits: u32) -> Network {
    Network {
        address: ip(address),
        bits,
    }
}
fn interface(name: &str, up: bool, addresses: &[Network]) -> Interface {
    Interface {
        name: name.into(),
        up,
        loopback: false,
        addresses: addresses.to_vec(),
    }
}

#[test]
fn wsl_adapters_are_known_by_name() {
    let nat = net("172.17.32.1", 20);
    let found = networks(&[
        interface("Ethernet", true, &[net("192.168.1.5", 24)]),
        interface("vEthernet (WSL)", true, &[nat, net("fe80::1", 64)]),
        interface(
            "vEthernet (WSL (Hyper-V firewall))",
            true,
            &[net("172.20.0.1", 20), net("169.254.3.4", 16)],
        ),
        interface("vEthernet (WSL)", false, &[net("172.30.0.1", 20)]),
        interface("vEthernet (Default Switch)", true, &[net("172.31.0.1", 20)]),
    ]);
    assert_eq!(found, [nat, net("172.20.0.1", 20)]);
    assert_eq!(nat.to_string(), "172.17.32.1/20");
}

#[test]
fn a_prefix_list_gives_the_network_of_an_address() {
    let prefixes = [
        (ip("172.17.32.0"), 20),
        (ip("172.17.32.1"), 32),
        (ip("172.17.47.255"), 32),
        (ip("224.0.0.0"), 4),
        (ip("fe80::"), 64),
    ];
    assert_eq!(on_link(ip("172.17.32.1"), &prefixes).bits, 20);
    assert_eq!(on_link(ip("fe80::7"), &prefixes).bits, 64);
    // Unknown means itself alone, never everything.
    assert_eq!(on_link(ip("10.0.0.1"), &prefixes).bits, 32);
    assert_eq!(on_link(ip("2001:db8::1"), &prefixes).bits, 128);
}

#[test]
fn a_default_route_is_never_an_on_link_prefix() {
    for (host, default, bits) in [("172.17.32.1", "0.0.0.0", 32), ("fd00::1", "::", 128)] {
        let prefixes = [(ip(default), 0), (ip(host), bits)];
        assert_eq!(on_link(ip(host), &prefixes), net(host, bits));
    }
    let network = on_link(ip("172.17.32.1"), &[(ip("0.0.0.0"), 0)]);
    assert!(!lets_in(ip("192.168.1.6"), ip("192.168.1.5"), &[network]));
}

#[test]
fn mapped_addresses_have_one_identity() {
    let vias = parse_vias("::ffff:10.0.0.4\n10.0.0.4\n::ffff:0.0.0.0\ntry ::ffff:10.0.0.5");
    assert_eq!(vias.used, [ip("10.0.0.4")]);
    assert_eq!(vias.trying, [ip("10.0.0.5")]);
    let mapped = ip("::ffff:10.0.0.4");
    assert_eq!(
        on_link(mapped, &[(ip("::ffff:10.0.0.0"), 120)]),
        net("10.0.0.4", 24)
    );
    assert_eq!(
        on_link(mapped, &[(ip("::ffff:0.0.0.0"), 96)]),
        net("10.0.0.4", 32)
    );
    // Shorter than the mapped part, so not a network of IPv4 addresses.
    for bits in [1, 24, 64, 95] {
        assert_eq!(on_link(mapped, &[(ip("::ffff:10.0.0.0"), bits)]).bits, 32);
        assert!(net("::ffff:10.0.0.1", bits).contains(ip("10.0.0.1")));
        assert!(!net("::ffff:10.0.0.1", bits).contains(ip("10.0.0.2")));
    }
    assert!(net("::ffff:10.0.0.1", 120).contains(ip("10.0.0.4")));
    assert!(!net("::ffff:10.0.0.1", 120).contains(ip("10.0.1.4")));
    assert!(lets_in(mapped, ip("10.0.0.4"), &[]));
    assert!(lets_in(ip("10.0.0.4"), mapped, &[]));
    let adapter = interface("vEthernet (WSL)", true, &[net("::ffff:172.17.32.1", 116)]);
    assert_eq!(networks(&[adapter]), [net("172.17.32.1", 20)]);
    let seen = Seen {
        networks: vec![net("::ffff:172.17.32.1", 116)],
        vias: vec![mapped, ip("127.0.0.1"), ip("10.0.0.5")],
        own: vec![ip("10.0.0.4"), ip("127.0.0.1"), ip("::ffff:10.0.0.5")],
    };
    let main = Some("[::ffff:127.0.0.1]:4000".parse().unwrap());
    assert_eq!(
        wanted(main, &seen),
        [
            ("10.0.0.4:4000".parse().unwrap(), Kind::Via),
            ("10.0.0.5:4000".parse().unwrap(), Kind::Via),
            ("172.17.32.1:4000".parse().unwrap(), Kind::Network),
        ]
        .into()
    );
}

#[cfg(windows)]
#[test]
fn an_unreadable_via_file_keeps_the_last_list_and_reads_interfaces() {
    use std::fs;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("wsl-via");
    let look = moepie_server::wsl::system(dir.path().to_owned()).unwrap();
    fs::create_dir(&file).unwrap();
    let cold = look().unwrap();
    assert!(cold.vias.is_empty() && cold.own.contains(&ip("127.0.0.1")));
    fs::remove_dir(&file).unwrap();
    fs::write(&file, "10.0.0.4\ntry 10.0.0.5").unwrap();
    let before = look().unwrap();
    assert_eq!(before.vias, [ip("10.0.0.4"), ip("10.0.0.5")]);
    fs::remove_file(&file).unwrap();
    fs::create_dir(&file).unwrap();
    let during = look().unwrap();
    assert_eq!(during.vias, before.vias);
    assert!(during.own.contains(&ip("127.0.0.1")));
    fs::remove_dir(&file).unwrap();
    assert!(look().unwrap().vias.is_empty());
}

#[test]
fn the_via_file_has_one_address_a_line() {
    let text = "10.0.0.132\r\n try 10.0.0.133\n10.0.0.132\n0.0.0.0\nnonsense\n\ntry ::\nfd00::1\n";
    let want = Vias {
        used: vec![ip("10.0.0.132"), ip("fd00::1")],
        trying: vec![ip("10.0.0.133")],
    };
    assert_eq!(parse_vias(text), want);
}

#[test]
fn only_a_gateway_on_loopback_needs_more_listeners() {
    let seen = Seen {
        networks: vec![net("172.17.32.1", 20)],
        vias: vec![ip("10.0.0.132"), ip("10.0.0.9"), ip("172.17.32.1")],
        own: vec![ip("10.0.0.132"), ip("172.17.32.1")],
    };
    let at = |text: &str| -> Option<SocketAddr> { Some(text.parse().unwrap()) };
    let on = wanted(at("127.0.0.1:4000"), &seen);
    // A via that is not this computer's now is left out, and one on the WSL
    // network is open to all of that network.
    let want = [
        ("10.0.0.132:4000".parse().unwrap(), Kind::Via),
        ("172.17.32.1:4000".parse().unwrap(), Kind::Network),
    ];
    assert_eq!(on, want.into());
    for main in ["0.0.0.0:4000", "[::]:4000", "192.168.1.5:4000"] {
        assert!(wanted(at(main), &seen).is_empty(), "{main}");
    }
    assert!(wanted(None, &seen).is_empty());
}

#[test]
fn a_via_lets_in_windows_and_wsl_only() {
    let networks = [net("172.17.32.1", 20)];
    let local = ip("10.0.0.132");
    for (peer, ok) in [
        ("10.0.0.132", true),
        ("172.17.38.240", true),
        ("172.17.48.1", false),
        ("10.0.0.20", false),
        ("192.168.1.5", false),
    ] {
        assert_eq!(lets_in(ip(peer), local, &networks), ok, "{peer}");
    }
}

/// 127.0.0.2 stands for an address on a WSL network, 127.0.0.4 for a via.
struct Fake(Arc<Mutex<Option<Seen>>>);
impl Fake {
    fn new() -> (Self, Look) {
        let state = Arc::new(Mutex::new(Some(Seen::default())));
        let read = state.clone();
        let look: Look = Arc::new(move || {
            let seen = read.lock().unwrap().clone();
            seen.ok_or_else(|| io::Error::other("cannot read the interfaces"))
        });
        (Self(state), look)
    }
    fn set(&self, seen: Option<Seen>, server: &Running) {
        *self.0.lock().unwrap() = seen;
        server.handle.look_for_wsl();
    }
}
fn network() -> Seen {
    Seen {
        networks: vec![net("127.0.0.2", 32)],
        ..Default::default()
    }
}
/// Sooner than the next look of its own, ten seconds after the last.
async fn answers(at: SocketAddr, want: bool) {
    let changed = async {
        while TcpStream::connect(at).await.is_ok() != want {
            sleep(Duration::from_millis(5)).await;
        }
    };
    let soon = Duration::from_secs(6);
    timeout(soon, changed).await.expect("not told");
}

#[tokio::test]
async fn listeners_come_and_go_with_the_networks() {
    let (app, _streams) = App::new("a");
    let (fake, look) = Fake::new();
    let mut options = options();
    options.wsl = Some(look);
    let mut server = Running::start(&app, options);
    let at = SocketAddr::new(ip("127.0.0.2"), server.at.port());
    assert!(within(refused(at)).await);
    fake.set(Some(network()), &server);
    answers(at, true).await;
    assert_eq!(within(quick(at)).await, "a");
    let mut kept = Client::to(at).await;
    within(kept.get("/")).await;
    // A look that fails is not a look that found nothing.
    fake.set(None, &server);
    sleep(Duration::from_millis(100)).await;
    assert_eq!(within(quick(at)).await, "a");
    fake.set(Some(Seen::default()), &server);
    answers(at, false).await;
    assert_eq!(within(kept.get("/")).await.body, "a");
    fake.set(Some(network()), &server);
    answers(at, true).await;
    // It follows the gateway to another port, without a look of its own.
    let to = free();
    assert_eq!(within(server.handle.relisten(vec![to])).await, Ok(to));
    answers(SocketAddr::new(at.ip(), to.port()), true).await;
    answers(at, false).await;
    server.stop();
    within(server.ended()).await.unwrap();
    assert!(within(refused(SocketAddr::new(at.ip(), to.port()))).await);
}

#[tokio::test]
async fn a_handover_lets_go_of_them_too() {
    let (app, _streams) = App::new("a");
    let (fake, look) = Fake::new();
    let mut options = options();
    options.wsl = Some(look);
    let mut server = Running::start(&app, options);
    let at = SocketAddr::new(ip("127.0.0.2"), server.at.port());
    fake.set(Some(network()), &server);
    answers(at, true).await;
    let _copy = server.handle.share_listener().await.unwrap();
    within(server.handle.hand_over()).await;
    answers(at, false).await;
    server.stop();
    within(server.ended()).await.unwrap();
}

#[tokio::test]
async fn a_blocked_look_cannot_hold_up_the_drain_or_finish() {
    let (app, mut streams) = App::new("a");
    let (started, mut entered) = tokio::sync::mpsc::unbounded_channel();
    let (release, gate) = std::sync::mpsc::channel::<()>();
    let gate = Mutex::new(gate);
    let mut options = options();
    options.wsl = Some(Arc::new(move || {
        let _ = started.send(());
        // Never returns while the server runs. Dropping the sender also
        // releases the worker if the assertion fails on the old server.
        let _ = gate.lock().unwrap().recv();
        Ok(Seen::default())
    }));
    let mut server = Running::start(&app, options);
    within(entered.recv()).await.unwrap();
    let mut client = Client::to(server.at).await;
    client.ask("/stream").await;
    within(client.until("first")).await;
    let stream = streams.recv().await.unwrap();
    server.stop();
    within(async {
        while server.handle.address().is_some() {
            tokio::task::yield_now().await;
        }
    })
    .await;
    tokio::time::pause();
    tokio::time::advance(Duration::from_millis(1500)).await;
    tokio::time::resume();
    stream.send("last".into()).await.unwrap();
    drop(stream);
    let ended = timeout(Duration::from_secs(1), server.ended()).await;
    drop(release);
    ended.expect("waiting for Look").unwrap();
    assert_eq!(*server.finished.lock().unwrap(), Some(0));
    assert!(within(client.rest()).await.ends_with("last\r\n0\r\n\r\n"));
}

#[tokio::test]
async fn handing_over_does_not_look_again() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let (app, _streams) = App::new("a");
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let mut options = options();
    options.wsl = Some(Arc::new(move || {
        count.fetch_add(1, Ordering::SeqCst);
        Ok(network())
    }));
    let mut server = Running::start(&app, options);
    let at = SocketAddr::new(ip("127.0.0.2"), server.at.port());
    answers(at, true).await;
    within(server.handle.hand_over()).await;
    answers(at, false).await;
    server.stop();
    within(server.ended()).await.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn the_same_address_switches_between_network_and_via() {
    let (app, _streams) = App::new("a");
    let (fake, look) = Fake::new();
    let mut options = options();
    options.wsl = Some(look);
    let mut server = Running::start(&app, options);
    let at = SocketAddr::new(ip("127.0.0.2"), server.at.port());
    let marker = SocketAddr::new(ip("127.0.0.5"), server.at.port());
    fake.set(Some(network()), &server);
    answers(at, true).await;
    assert_eq!(within(quick(at)).await, "a");
    // The later address opens after the changed one has been handled.
    fake.set(
        Some(Seen {
            vias: vec![at.ip()],
            own: vec![at.ip()],
            networks: vec![net("127.0.0.5", 32)],
        }),
        &server,
    );
    answers(marker, true).await;
    let socket = TcpSocket::new_v4().unwrap();
    socket.bind("127.0.0.3:0".parse().unwrap()).unwrap();
    let mut client = Client::on(socket.connect(at).await.unwrap());
    let closed = timeout(Duration::from_secs(1), client.rest()).await;
    assert_eq!(closed.expect("via still open to the LAN"), "");
    let mut back = network();
    back.networks.push(net("127.0.0.6", 32));
    fake.set(Some(back), &server);
    answers(SocketAddr::new(ip("127.0.0.6"), server.at.port()), true).await;
    // From another address. Every door lets this computer call its own.
    let socket = TcpSocket::new_v4().unwrap();
    socket.bind("127.0.0.3:0".parse().unwrap()).unwrap();
    let mut client = Client::on(socket.connect(at).await.unwrap());
    assert_eq!(within(client.get("/")).await.body, "a");
    server.stop();
    within(server.ended()).await.unwrap();
}

#[tokio::test]
async fn a_via_closes_connections_from_the_local_network() {
    let (app, _streams) = App::new("a");
    let (fake, look) = Fake::new();
    let mut options = options();
    options.wsl = Some(look);
    let server = Running::start(&app, options);
    let at = SocketAddr::new(ip("127.0.0.4"), server.at.port());
    let seen = Seen {
        networks: vec![net("127.0.0.2", 32)],
        vias: vec![at.ip()],
        own: vec![at.ip()],
    };
    fake.set(Some(seen), &server);
    answers(at, true).await;
    let from = async |source: &str| {
        let socket = TcpSocket::new_v4().unwrap();
        socket.bind(SocketAddr::new(ip(source), 0)).unwrap();
        Client::on(socket.connect(at).await.unwrap())
    };
    for source in ["127.0.0.4", "127.0.0.2"] {
        let mut client = within(from(source)).await;
        assert_eq!(within(client.get("/")).await.body, "a", "{source}");
    }
    let mut other = within(from("127.0.0.3")).await;
    assert_eq!(within(other.rest()).await, "");
}
