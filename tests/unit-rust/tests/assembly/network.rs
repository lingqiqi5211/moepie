use super::*;
use axum::extract::ConnectInfo;
use moepie_core::clock::SystemClock;
use moepie_gateway::guard::allow::Allow;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

#[tokio::test]
async fn small5_exchange_uses_the_listener_address_cache() {
    use moepie_core::{
        access::{Edit, NewKey, oidc},
        clock::Clock,
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let dir = peers::home::TestSandbox::create();
    let proxy = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = proxy.local_addr().unwrap();
    assert!(!matches!(at.port(), 3425 | 3430));
    let settings = GatewaySettings {
        proxy: format!("http://{at}"),
        ..Default::default()
    };
    let runtime = Runtime::create(dir.home(), settings, Arc::new(SystemClock)).unwrap();
    let env = Environment {
        addr: "127.0.0.1:0".into(),
        metadata: Some("http://127.0.0.1:0/disabled".into()),
        wsl: Some(Arc::new(|| Ok(Default::default()))),
        ..Default::default()
    };
    let server = GatewayServer::open(Arc::new(runtime), env).await.unwrap();
    let keys = KeyStore::create(&dir.home().join("v2").join(access::FILE_NAME)).unwrap();
    let parent = keys.add("parent", NewKey::Generated).unwrap();
    keys.edit(
        &parent.key.id,
        &keys.list().unwrap().revision,
        Edit::Issues(true),
        SystemClock.now(),
    )
    .unwrap();
    oidc::add(
        dir.home(),
        oidc::Rule {
            issuer: "https://buildhost".into(),
            key: parent.key.id.clone(),
            claims: [("sub".into(), "project".into())].into(),
            ..Default::default()
        },
    )
    .unwrap();
    let reads = Arc::new(AtomicUsize::new(0));
    let n = reads.clone();
    server.owner.as_ref().unwrap().publish.send_modify(|guard| {
        let policy = Arc::make_mut(&mut guard.policy);
        assert!(policy.lookup.is_some());
        policy.lookup = Some(network::lookup(move || {
            n.fetch_add(1, Ordering::SeqCst);
            Ok(vec!["8.8.4.4".parse().unwrap()])
        }));
    });
    let addr = server.control().address().unwrap();
    assert!(!matches!(addr.port(), 3425 | 3430));
    let (stop, rx) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(server.run(async {
        let _ = rx.await;
    }));
    let tunnel = async {
        let (mut peer, _) = proxy.accept().await.unwrap();
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") && head.len() < 4096 {
            head.push(peer.read_u8().await.unwrap());
        }
        assert!(head.starts_with(b"CONNECT buildhost:443 "));
        peer.write_all(b"HTTP/1.1 502 Test\r\nContent-Length: 0\r\n\r\n")
            .await
            .unwrap();
    };
    let req = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .post(format!("http://{addr}/v1/magpie/keys/oidc"))
        .bearer_auth(concat!(
            "eyJhbGciOiJSUzI1NiIsImtpZCI6ImZha2UifQ.",
            "eyJpc3MiOiJodHRwczovL2J1aWxkaG9zdCIsImF1ZCI6ImNpIn0.AA"
        ))
        .send();
    let (response, ()) =
        tokio::time::timeout(Duration::from_secs(8), async { tokio::join!(req, tunnel) })
            .await
            .unwrap();
    stop.send(()).unwrap();
    task.await.unwrap().unwrap();
    assert_eq!(response.unwrap().status(), 401);
    assert_eq!(reads.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn address_exception_is_lazy_shared_and_cleared_on_failure() {
    let reads = Arc::new(AtomicUsize::new(0));
    let n = reads.clone();
    let (started, mut calls) = tokio::sync::mpsc::unbounded_channel();
    let lookup = network::lookup(move || {
        started.send(std::thread::current().id()).unwrap();
        match n.fetch_add(1, Ordering::SeqCst) {
            0 => Ok(vec!["::ffff:192.0.2.7".parse().unwrap()]),
            1 => Err(io::ErrorKind::PermissionDenied.into()),
            _ => Ok(vec![]),
        }
    });
    let mut p = Policy::new(Some(&GatewaySettings::default()), "");
    p.lookup = Some(lookup);
    p.own.push("8.8.4.4".parse().unwrap());
    p.shared = true;
    let mut guard = Guard {
        policy: Arc::new(p),
        keys: KeyStore::unconfigured(),
        clock: Arc::new(SystemClock),
        throttle: Default::default(),
    };
    async fn check(g: &Guard, addr: &str) -> Result<(), moepie_gateway::guard::Error> {
        let mut req = Request::builder()
            .uri("/me")
            .header("host", "localhost")
            .extension(ConnectInfo(addr.parse::<SocketAddr>().unwrap()))
            .body(axum::body::Body::empty())
            .unwrap();
        g.authorize(&mut req).await.map(|_| ())
    }
    let peer = "192.0.2.7:12345";
    assert_eq!(check(&guard, peer).await, Ok(()));
    Arc::make_mut(&mut guard.policy).allow = Allow::new(None, "192.0.2.6");
    assert_eq!(check(&guard, "127.0.0.1:12345").await, Ok(()));
    assert_eq!(check(&guard, "192.0.2.6:12345").await, Ok(()));
    assert_eq!(reads.load(Ordering::SeqCst), 0);
    let _hold = freeze();
    let (one, two) = tokio::join!(check(&guard, peer), check(&guard, peer));
    assert_eq!((one, two), (Ok(()), Ok(())));
    assert_eq!(
        guard.policy.outbound_addresses().await.as_ref(),
        [peer.parse::<SocketAddr>().unwrap().ip()]
    );
    let first = calls.try_recv().unwrap();
    tokio::time::advance(Duration::from_millis(999)).await;
    assert_eq!(check(&guard, peer).await, Ok(()));
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    tokio::time::advance(Duration::from_millis(1)).await;
    assert_eq!(
        check(&guard, peer).await,
        Err(moepie_gateway::guard::Error::Forbidden)
    );
    assert!(guard.policy.outbound_addresses().await.is_empty());
    assert_eq!(calls.try_recv().unwrap(), first);
    tokio::time::advance(Duration::from_secs(1)).await;
    assert_eq!(
        check(&guard, peer).await,
        Err(moepie_gateway::guard::Error::Forbidden)
    );
    assert_eq!(reads.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn failed_scan_still_revokes_missing_or_broken_guest_proof() {
    use moepie_gateway::guard::allow::WslKey;
    async fn trusted(guard: Guard, proof: &str) -> bool {
        let mut req = Request::builder()
            .uri("/me")
            .header("host", "localhost")
            .header("x-api-key", proof)
            .extension(ConnectInfo(
                "172.17.32.1:12345".parse::<SocketAddr>().unwrap(),
            ))
            .extension(Destination("172.17.32.1".parse().unwrap()))
            .body(axum::body::Body::empty())
            .unwrap();
        guard.authorize(&mut req).await.is_ok()
    }
    for corrupt in [false, true] {
        let dir = peers::home::TestSandbox::create();
        let original = WslKey::provision(dir.home()).unwrap();
        let (tx, rx) = watch::channel(Guard {
            policy: Arc::new(Policy::new(None, "")),
            keys: KeyStore::unconfigured(),
            clock: Arc::new(SystemClock),
            throttle: Default::default(),
        });
        let tx = Arc::new(tx);
        let calls = AtomicUsize::new(0);
        let (entered, mut started) = tokio::sync::mpsc::unbounded_channel();
        let (release, blocked) = std::sync::mpsc::channel();
        let blocked = std::sync::Mutex::new(blocked);
        let scan = network::observe(
            Arc::new(move || {
                let call = calls.fetch_add(1, Ordering::SeqCst);
                if call == 1 {
                    entered.send(()).unwrap();
                    blocked
                        .lock()
                        .unwrap()
                        .recv_timeout(Duration::from_secs(10))
                        .unwrap();
                }
                if call == 0 {
                    Ok(crate::wsl::Seen {
                        vias: vec!["172.17.32.1".parse().unwrap()],
                        ..Default::default()
                    })
                } else {
                    Err(io::ErrorKind::Interrupted.into())
                }
            }),
            dir.home().into(),
            Arc::downgrade(&tx),
        );
        scan().unwrap();
        let current = || rx.borrow().clone();
        assert!(trusted(current(), &original).await);
        let path = dir.path("wsl-key");
        std::fs::remove_file(&path).unwrap();
        let rotated = WslKey::provision(dir.home()).unwrap();
        let blocked_scan = scan.clone();
        let pending = tokio::task::spawn_blocking(move || blocked_scan());
        tokio::time::timeout(Duration::from_secs(10), started.recv())
            .await
            .unwrap()
            .unwrap();
        let old_allowed = trusted(current(), &original).await;
        let new_allowed = trusted(current(), &rotated).await;
        release.send(()).unwrap();
        assert_eq!((old_allowed, new_allowed), (false, true));
        assert_eq!(
            pending.await.unwrap().unwrap_err().kind(),
            io::ErrorKind::Interrupted
        );
        assert!(!trusted(current(), &original).await);
        assert!(trusted(current(), &rotated).await);
        if corrupt {
            std::fs::write(path, b"broken").unwrap();
        } else {
            std::fs::remove_file(path).unwrap();
        }
        assert_eq!(scan().unwrap_err().kind(), io::ErrorKind::Interrupted);
        assert!(rx.borrow().policy.wsl.is_none(), "corrupt={corrupt}");
        assert!(!trusted(current(), &rotated).await);
    }
}

// Keep the paused clock from jumping past an outstanding OS thread.
fn freeze() -> std::sync::mpsc::Sender<()> {
    let (hold, gate) = std::sync::mpsc::channel();
    tokio::task::spawn_blocking(move || gate.recv_timeout(Duration::from_secs(10)));
    tokio::time::pause();
    hold
}

fn pending(mut request: impl Future + Unpin) {
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    assert!(std::pin::Pin::new(&mut request).poll(&mut cx).is_pending());
}

#[tokio::test]
async fn cancelled_waiters_share_the_live_address_read() {
    let ip = "192.0.2.7".parse().unwrap();
    let (release, gate) = std::sync::mpsc::channel();
    let gate = std::sync::Mutex::new(gate);
    let (start, mut reads) = tokio::sync::mpsc::unbounded_channel();
    let lookup = network::lookup(move || {
        start.send(()).unwrap();
        gate.lock()
            .unwrap()
            .recv_timeout(Duration::from_secs(10))
            .map_err(io::Error::other)?;
        Ok(vec![ip])
    });
    let _hold = freeze();
    let mut first = lookup();
    tokio::select! {
        result = &mut first => panic!("read still gated: {result:?}"),
        Some(()) = reads.recv() => (),
    }
    drop(first);
    for _ in 0..8 {
        pending(lookup());
        tokio::time::advance(Duration::from_millis(100)).await;
    }
    let mut local = lookup();
    pending(&mut local);
    release.send(()).unwrap();
    assert!(local.await.contains(ip));
    tokio::time::advance(Duration::from_millis(999)).await;
    assert_eq!(lookup().await.outbound().as_ref(), [ip]);
    assert!(reads.try_recv().is_err());
}

#[tokio::test]
async fn timed_out_read_clears_addresses_and_discards_late_result() {
    let stale = "192.0.2.7".parse().unwrap();
    let fresh = "192.0.2.8".parse().unwrap();
    let (release, gate) = std::sync::mpsc::channel();
    let gate = std::sync::Mutex::new(gate);
    let (start, mut reads) = tokio::sync::mpsc::unbounded_channel();
    let calls = AtomicUsize::new(0);
    let lookup = network::lookup(move || {
        let call = calls.fetch_add(1, Ordering::SeqCst);
        start.send(call).unwrap();
        if call == 1 {
            gate.lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(10))
                .map_err(io::Error::other)?;
        }
        Ok(vec![if call < 2 { stale } else { fresh }])
    });
    let _hold = freeze();
    assert_eq!(lookup().await.outbound().as_ref(), [stale]);
    assert_eq!(reads.recv().await, Some(0));
    tokio::time::advance(Duration::from_secs(1)).await;
    let mut request = lookup();
    tokio::select! {
        result = &mut request => panic!("read still gated: {result:?}"),
        call = reads.recv() => assert_eq!(call, Some(1)),
    }
    tokio::time::advance(Duration::from_millis(999)).await;
    pending(lookup());
    // Tokio rounds the deadline up to the next timer tick.
    tokio::time::advance(Duration::from_millis(2)).await;
    assert!(request.await.outbound().is_empty());
    release.send(()).unwrap();
    tokio::time::advance(Duration::from_millis(999)).await;
    assert!(lookup().await.outbound().is_empty());
    assert!(reads.try_recv().is_err());
    tokio::time::advance(Duration::from_millis(1)).await;
    assert!(!lookup().await.contains(stale));
    assert_eq!(lookup().await.outbound().as_ref(), [fresh]);
    assert_eq!(reads.recv().await, Some(2));
}

#[tokio::test]
async fn a_stalled_address_lookup_never_starts_a_second_read() {
    let (release, gate) = std::sync::mpsc::channel::<()>();
    let gate = std::sync::Mutex::new(gate);
    let count = Arc::new(AtomicUsize::new(0));
    let calls = count.clone();
    let lookup = network::lookup(move || {
        calls.fetch_add(1, Ordering::SeqCst);
        let _ = gate.lock().unwrap().recv();
        Ok(Vec::new())
    });
    tokio::time::pause();
    for _ in 0..3 {
        assert!(lookup().await.outbound().is_empty());
        tokio::time::advance(Duration::from_secs(1)).await;
    }
    drop(lookup);
    tokio::time::resume();
    drop(release);
    tokio::time::timeout(Duration::from_secs(5), async {
        while count.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(count.load(Ordering::SeqCst), 1);
}
