use super::*;
use moepie_server::{listen::interfaces::Network, wsl::Seen};
use tokio::net::TcpStream;

#[tokio::test]
async fn moves_restore_the_live_and_saved_port_on_failure() {
    let first = address(&socket().await);
    let h = home(GatewaySettings {
        port: first.port(),
        ..Default::default()
    });
    let mut env = environment();
    env.addr.clear();
    let srv = TestServer::start(&h, env).await;
    assert_eq!(srv.at(), first);
    let blocked = socket().await;
    let other = address(&blocked);
    let copy = srv.control.share_listener().await.unwrap();
    assert_eq!(copy.listener().local_addr().unwrap(), first);
    assert_eq!(
        srv.change(&h, |s| s.port = other.port()).await,
        Err(Problem::Shared)
    );
    assert_eq!(srv.runtime.pin().generation.settings.port, first.port());
    drop(copy);
    let failure = srv
        .change(&h, |s| {
            s.port = other.port();
            s.allow_ips.push("192.0.2.1".into());
            s.classify_timeout = 3;
        })
        .await;
    assert_eq!(failure, Err(Problem::Taken(other.port())));
    let restored = GatewayFile::open(h.home()).unwrap().snapshot();
    assert_eq!(restored.settings.port, first.port());
    assert!(restored.settings.allow_ips.is_empty());
    assert_eq!(restored.settings.classify_timeout, 3);
    assert_eq!(srv.at(), first);
    expect(srv.request(Method::GET, "/"), 200).await;
    let mut retained = listener_support::Client::to(first).await;
    let proxy = "GET / HTTP/1.1\r\nHost: localhost\r\nX-Forwarded-For: 192.0.2.1\r\n\r\n";
    retained.send(proxy).await;
    assert_eq!(retained.reply().await.status, 403);
    drop(blocked);
    assert_eq!(
        srv.change(&h, |s| {
            s.port = other.port();
            s.cors_origins.push("https://new.invalid".into());
        })
        .await,
        Ok(other)
    );
    retained
        .send("GET / HTTP/1.1\r\nHost: localhost\r\nOrigin: https://new.invalid\r\n\r\n")
        .await;
    assert_eq!(retained.reply().await.status, 401);
    expect(
        srv.request(Method::GET, "/")
            .header("origin", "https://new.invalid"),
        401,
    )
    .await;
    drop(retained);
    assert!(TcpStream::connect(first).await.is_err());
    expect(srv.request(Method::GET, "/"), 200).await;
    expect(srv.remote("/"), 403).await;
    srv.end().await;
}

#[tokio::test]
async fn sharing_changes_cover_old_connections_and_preserve_authentication_debt() {
    let h = home(Default::default());
    let mut env = environment();
    env.trust_proxy = true;
    let srv = TestServer::start(&h, env).await;
    let at = srv.at();
    let local_proxy = || {
        srv.request(Method::GET, "/")
            .header("x-forwarded-for", "192.0.2.1")
    };
    expect(srv.remote("/"), 403).await;
    for open in [true, false, true] {
        assert_eq!(srv.change(&h, |s| s.lan = open).await, Ok(at));
        expect(srv.remote("/"), if open { 401 } else { 403 }).await;
    }
    expect(local_proxy(), 200).await;
    assert_eq!(
        srv.change(&h, |s| s.allow_ips.push("192.0.2.9".into()))
            .await,
        Ok(at)
    );
    expect(local_proxy(), 401).await;
    // Keep Tokio from advancing to the next request deadline while waiting
    // for real socket I/O. The watchdog only detects a stalled test.
    let (release, gate) = std::sync::mpsc::channel::<()>();
    let watchdog = tokio::task::spawn_blocking(move || gate.recv_timeout(Duration::from_secs(15)));
    tokio::time::pause();
    let start = tokio::time::Instant::now();
    tokio::select! {
        () = debt_after_reload(&srv, &h, at) => (),
        _ = watchdog => panic!("pending authentication across reload"),
    }
    assert_eq!(start.elapsed(), Duration::ZERO, "throttle clock advanced");
    tokio::time::resume();
    drop(release);
    srv.end().await;
}

async fn debt_after_reload(srv: &TestServer, h: &TestSandbox, at: SocketAddr) {
    // A stalled filesystem or scheduler may cost a real second. Keep refill
    // time fixed while real requests use the same running listener.
    let replies = futures_util::future::join_all((0..55).map(|_| srv.remote("/").send())).await;
    let codes: Vec<_> = replies
        .into_iter()
        .map(|r| r.unwrap().status().as_u16())
        .collect();
    assert!(codes.contains(&429) && codes.contains(&401));
    assert!(codes.iter().all(|code| matches!(code, 401 | 429)));
    expect(srv.remote("/"), 429).await;
    assert_eq!(srv.change(h, |s| s.allow_ips.clear()).await, Ok(at));
    expect(srv.remote("/"), 429).await;
    let keys = srv.control.keys();
    keys.add("after reload", NewKey::Custom(KEY)).unwrap();
    expect(srv.remote("/").bearer_auth(KEY), 200).await;
}

#[tokio::test]
async fn tls_and_public_host_apply_at_the_outer_router() {
    let h = shared();
    let mut env = environment();
    let files = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/tls");
    env.cert = files.join("first.pem").display().to_string();
    env.key = files.join("first.key").display().to_string();
    env.public_url = "https://fixture.invalid/".into();
    let srv = TestServer::start(&h, env).await;
    let tls = Client::builder()
        .no_proxy()
        .tls_built_in_root_certs(false)
        .add_root_certificate(
            reqwest::Certificate::from_pem(include_bytes!("../../fixtures/tls/first.pem")).unwrap(),
        )
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    let get = || tls.get(format!("https://{}/", srv.at()));
    expect(
        get()
            .header("host", "fixture.invalid")
            .header("sec-fetch-site", "same-origin"),
        200,
    )
    .await;
    expect(get().header(PAGE, "1"), 401).await;
    expect(srv.request(Method::GET, "/"), 200).await;
    // Use a second request as an accept barrier, then advance only Tokio time.
    let (release, gate) = std::sync::mpsc::channel::<()>();
    let watchdog = tokio::task::spawn_blocking(move || gate.recv_timeout(Duration::from_secs(15)));
    tokio::time::pause();
    let mut silent = listener_support::Client::to(srv.at()).await;
    let mut barrier = listener_support::Client::to(srv.at()).await;
    assert_eq!(barrier.get("/").await.status, 200);
    tokio::time::advance(Duration::from_secs(9)).await;
    assert_eq!(barrier.get("/").await.status, 200);
    assert!(
        matches!(silent.io.try_read(&mut [0]),Err(e) if e.kind()==std::io::ErrorKind::WouldBlock)
    );
    tokio::time::advance(Duration::from_millis(1001)).await;
    tokio::select! {
        value=silent.rest()=>assert!(value.is_empty()),
        _=watchdog=>panic!("TLS timeout not armed"),
    }
    tokio::time::resume();
    drop(release);
    drop(barrier);
    srv.end().await;
}

#[tokio::test]
async fn one_wsl_read_serves_listener_and_guard() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let h = home(Default::default());
    let mut env = environment();
    let reads = Arc::new(AtomicUsize::new(0));
    let count = reads.clone();
    let (started, mut first) = tokio::sync::mpsc::unbounded_channel();
    env.wsl = Some(Arc::new(move || {
        count.fetch_add(1, Ordering::SeqCst);
        let _ = started.send(());
        Ok(Seen::default())
    }));
    // Keep the runtime from auto-advancing while loopback I/O is pending.
    let (release, gate) = std::sync::mpsc::channel::<()>();
    let watchdog = tokio::task::spawn_blocking(move || gate.recv_timeout(Duration::from_secs(15)));
    tokio::time::pause();
    let srv = TestServer::start(&h, env).await;
    timeout(Duration::from_secs(5), first.recv())
        .await
        .unwrap()
        .unwrap();
    expect(srv.request(Method::GET, "/"), 200).await;
    srv.end().await;
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    tokio::time::resume();
    release.send(()).unwrap();
    watchdog.await.unwrap().unwrap();
}

#[tokio::test]
async fn simulated_wsl_interface_gets_the_same_guard_and_drains() {
    let h = shared();
    let mut env = environment();
    let primary = listener_support::shared();
    assert!(!matches!(primary.port(), 3425 | 3430));
    env.addr = primary.to_string();
    let at = listener_support::beside(primary);
    let ip = at.ip();
    env.wsl = Some(Arc::new(move || {
        Ok(Seen {
            networks: vec![Network {
                address: ip,
                bits: 24,
            }],
            ..Seen::default()
        })
    }));
    let srv = TestServer::start(&h, env).await;
    assert_eq!(srv.at(), primary);
    let connected = timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(socket) = TcpStream::connect(at).await {
                break socket;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    drop(connected);
    expect(srv.http.get(format!("http://{at}/")).header(PAGE, "1"), 401).await;
    srv.end().await;
    assert!(TcpStream::connect(at).await.is_err());
}
