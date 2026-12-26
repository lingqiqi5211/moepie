use super::*;
use axum::extract::ConnectInfo;
use moepie_core::clock::SystemClock;
use moepie_gateway::guard::allow::Allow;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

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
    let (release, gate) = std::sync::mpsc::channel::<()>();
    let _watch = tokio::task::spawn_blocking(move || gate.recv_timeout(Duration::from_secs(10)));
    tokio::time::pause();
    let (one, two) = tokio::join!(check(&guard, peer), check(&guard, peer));
    assert_eq!((one, two), (Ok(()), Ok(())));
    let first = calls.try_recv().unwrap();
    tokio::time::advance(Duration::from_millis(999)).await;
    assert_eq!(check(&guard, peer).await, Ok(()));
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    tokio::time::advance(Duration::from_millis(1)).await;
    assert_eq!(
        check(&guard, peer).await,
        Err(moepie_gateway::guard::Error::Forbidden)
    );
    assert_eq!(calls.try_recv().unwrap(), first);
    tokio::time::advance(Duration::from_secs(1)).await;
    assert_eq!(
        check(&guard, peer).await,
        Err(moepie_gateway::guard::Error::Forbidden)
    );
    assert_eq!(reads.load(Ordering::SeqCst), 3);
    tokio::time::resume();
    drop(release);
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
        let scan = network::observe(
            Arc::new(move || {
                if calls.fetch_add(1, Ordering::SeqCst) == 0 {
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
        assert_eq!(scan().unwrap_err().kind(), io::ErrorKind::Interrupted);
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

#[tokio::test(start_paused = true)]
async fn cancelled_address_lookup_starts_backoff() {
    let (release, gate) = std::sync::mpsc::channel::<()>();
    let gate = std::sync::Mutex::new(gate);
    let lookup = network::lookup(move || {
        let _ = gate.lock().unwrap().recv();
        Ok(vec![])
    });
    let ip = "192.0.2.7".parse().unwrap();
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    let mut request = lookup(ip);
    assert!(request.as_mut().poll(&mut cx).is_pending());
    tokio::time::advance(Duration::from_millis(800)).await;
    drop(request);
    tokio::time::advance(Duration::from_millis(999)).await;
    assert_eq!(
        lookup(ip).as_mut().poll(&mut cx),
        std::task::Poll::Ready(false)
    );
    tokio::time::advance(Duration::from_millis(1)).await;
    assert!(lookup(ip).as_mut().poll(&mut cx).is_pending());
    drop(release);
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
    let ip = "192.0.2.1".parse().unwrap();
    for _ in 0..3 {
        assert!(!lookup(ip).await);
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
