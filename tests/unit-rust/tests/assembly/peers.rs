//! Exercise the same outer router as production. Substitute only the facts
//! obtained from the accepted loopback socket, never an HTTP header.
#[path = "../../../support/home.rs"]
pub(super) mod home;
use super::*;
use axum::extract::ConnectInfo;
use moepie_core::clock::SystemClock;
use moepie_gateway::guard::allow::{Wsl, WslKey};
use std::time::Duration;

async fn guest(mut request: Request, next: Next) -> Response {
    let wrong = request.uri().path() == "/wrong";
    let facts = request.extensions_mut().get_mut::<Connection>().unwrap();
    assert!(facts.local.ip().is_loopback() && facts.peer.ip().is_loopback());
    let via = facts.local.ip() == std::net::Ipv4Addr::new(127, 0, 0, 2);
    facts.peer.set_ip(
        if via { "172.17.32.1" } else { "172.17.38.240" }
            .parse()
            .unwrap(),
    );
    facts.local.set_ip(
        if wrong { "172.17.32.2" } else { "172.17.32.1" }
            .parse()
            .unwrap(),
    );
    let peer = facts.peer;
    request.extensions_mut().insert(ConnectInfo(peer));
    next.run(request).await
}

#[tokio::test]
async fn wsl_scan_reaches_the_running_guard_and_survives_a_read_failure() {
    use crate::{listen::interfaces::Network, wsl::Seen};
    use std::sync::atomic::{AtomicUsize, Ordering};
    let dir = home::TestSandbox::create();
    let proof = WslKey::provision(dir.home()).unwrap();
    let runtime = Arc::new(
        Runtime::create(
            dir.home(),
            GatewaySettings::default(),
            Arc::new(SystemClock),
        )
        .unwrap(),
    );
    let count = AtomicUsize::new(0);
    let (started, mut scans) = tokio::sync::mpsc::unbounded_channel();
    let ip = std::net::IpAddr::from([127, 0, 0, 2]);
    let look = move || {
        let n = count.fetch_add(1, Ordering::SeqCst);
        started.send(std::thread::current().id()).unwrap();
        if n == 1 {
            return Err(io::ErrorKind::Interrupted.into());
        }
        // Only the loopback network can be bound. The test via is never
        // among our own addresses, so it only supplies guard evidence.
        Ok(Seen {
            networks: vec![Network {
                address: ip,
                bits: 32,
            }],
            vias: if n == 0 {
                vec!["172.17.32.1".parse().unwrap()]
            } else {
                vec![]
            },
            own: vec![],
        })
    };
    let env = Environment {
        addr: "127.0.0.1:0".into(),
        metadata: Some("http://127.0.0.1:0/disabled".into()),
        wsl: Some(Arc::new(look)),
        ..Default::default()
    };
    let srv = GatewayServer::assemble(Source::Directory(runtime.clone()), env, |routes| {
        routes.layer(middleware::from_fn(guest))
    })
    .await
    .unwrap();
    let mut observed = srv.owner.as_ref().unwrap().publish.subscribe();
    let control = srv.control();
    let port = control.address().unwrap().port();
    assert!(!matches!(port, 3425 | 3430));
    let at = SocketAddr::new(ip, port);
    let (tx, rx) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(srv.run(async {
        let _ = rx.await;
    }));
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let status = |path: &'static str| {
        http.get(format!("http://{at}{path}"))
            .bearer_auth(&proof)
            .send()
    };
    tokio::time::timeout(Duration::from_secs(12), async {
        let thread = scans.recv().await.unwrap();
        loop {
            if let Ok(reply) = status("/").await {
                assert_eq!(reply.status(), 200);
                break;
            }
            tokio::task::yield_now().await;
        }
        assert_eq!(status("/wrong").await.unwrap().status(), 403);
        let mut changes = control.changes();
        let file = moepie_core::gateway_settings::GatewayFile::open(dir.home()).unwrap();
        let old = file.snapshot();
        let mut next = old.settings.clone();
        next.allow_ips.push("192.0.2.1".into());
        file.replace(&old.revision(), next).unwrap();
        runtime.reload().unwrap();
        changes.changed().await.unwrap();
        observed.borrow_and_update();
        control.listener.look_for_wsl();
        assert_eq!(scans.recv().await.unwrap(), thread);
        observed.changed().await.unwrap();
        assert_eq!(status("/").await.unwrap().status(), 200);
        control.listener.look_for_wsl();
        assert_eq!(scans.recv().await.unwrap(), thread);
        observed.changed().await.unwrap();
        assert_eq!(status("/").await.unwrap().status(), 403);
    })
    .await
    .unwrap();
    tx.send(()).unwrap();
    task.await.unwrap().unwrap();
}

#[tokio::test(start_paused = true)]
async fn stalled_shutdown_steps_still_reach_the_store_in_order() {
    use std::cell::Cell;
    let stage = Cell::new(0);
    let start = tokio::time::Instant::now();
    let err = crate::gateway::finish(
        async {
            assert_eq!(stage.replace(1), 0);
            std::future::pending().await
        },
        async {
            assert_eq!(stage.replace(2), 1);
            std::future::pending().await
        },
        async {
            assert_eq!(stage.replace(3), 2);
            Ok(())
        },
    )
    .await
    .unwrap_err();
    assert_eq!(stage.get(), 3);
    assert_eq!(err.kind(), io::ErrorKind::TimedOut);
    assert_eq!(start.elapsed(), Duration::from_secs(20));
}

#[tokio::test]
async fn policy_is_active_on_both_edges_of_a_shared_listener() {
    let bind = || TcpListener::bind("127.0.0.1:0").unwrap();
    let shared_origin =
        moepie_gateway::guard::origin::Origin::configured("https://common.invalid").unwrap();
    let make = |lan, list: &str| {
        let mut policy = Policy::new(
            Some(&GatewaySettings {
                lan,
                ..Default::default()
            }),
            list,
        );
        policy.origins.push(shared_origin.clone());
        policy
    };
    let (tx, rx) = watch::channel(Guard {
        policy: Arc::new(make(false, "")),
        keys: KeyStore::unconfigured(),
        clock: Arc::new(SystemClock),
        throttle: Default::default(),
    });
    let options = Options::new(vec!["127.0.0.1:0".parse().unwrap()], Sockets::default());
    let server = Server::open(Guard::follow(Router::new(), rx.clone()), options).unwrap();
    let handle = server.handle();
    let allowed = |n| {
        let policy = rx.borrow().policy.clone();
        policy.shared
            && policy
                .allow
                .permits(std::net::Ipv4Addr::new(192, 0, 2, n).into(), &[])
    };
    for (lan, list, during, after) in [
        (
            true,
            "192.0.2.0/31",
            [false, false, false],
            [true, true, false],
        ),
        (
            true,
            "192.0.2.1,192.0.2.2",
            [false, true, false],
            [false, true, true],
        ),
        (true, "", [false, true, true], [true, true, true]),
        (false, "", [false, false, false], [false, false, false]),
    ] {
        let at = bind().local_addr().unwrap();
        assert!(!matches!(at.port(), 3425 | 3430));
        let before = handle.address().unwrap();
        assert_ne!(before, at);
        let mut next = make(lan, list);
        next.origins.push(
            moepie_gateway::guard::origin::Origin::configured(&format!(
                "https://new.invalid:{}",
                at.port()
            ))
            .unwrap(),
        );
        let result = reload::publish_around(&tx, next, async {
            assert_eq!([0, 1, 2].map(allowed), during);
            assert!(rx.borrow().policy.origins == std::slice::from_ref(&shared_origin));
            let bound = handle.relisten(vec![at]).await?;
            assert!(rx.borrow().policy.origins == std::slice::from_ref(&shared_origin));
            assert_eq!([0, 1, 2].map(allowed), during);
            assert!(tokio::net::TcpStream::connect(before).await.is_err());
            Ok(bound)
        })
        .await;
        assert_eq!(result, Ok(at));
        assert_eq!(handle.address(), Some(at));
        assert_eq!(rx.borrow().policy.origins.len(), 2);
        assert_eq!([0, 1, 2].map(allowed), after);
    }
    let blocked = bind();
    let wanted = blocked.local_addr().unwrap();
    let result = reload::publish_around(&tx, make(true, ""), async {
        assert!(!allowed(1));
        handle.relisten(vec![wanted]).await
    })
    .await;
    assert!(!allowed(1));
    assert_eq!(rx.borrow().policy.origins.len(), 2);
    assert_eq!(result, Err(Problem::Taken(wanted.port())));
    server.run(async {}, async { Ok(()) }).await.unwrap();
}

#[tokio::test]
async fn socket_destination_and_peer_are_both_required_for_guest_access() {
    let sandbox = home::TestSandbox::create();
    assert!(!sandbox.environment().is_empty());
    let key = WslKey::provision(sandbox.home()).unwrap();
    let proof = WslKey::load(sandbox.home()).unwrap().unwrap();
    let mut initial = Policy::new(None, "");
    initial.wsl = Some(Wsl::new(proof, &["172.17.32.1/20"], vec![]));
    let (publish, guard) = watch::channel(Guard {
        policy: Arc::new(initial),
        keys: KeyStore::unconfigured(),
        clock: Arc::new(SystemClock),
        throttle: Default::default(),
    });
    let options = Options::new(vec!["127.0.0.1:0".parse().unwrap()], Sockets::default());
    let host = Running::from_catalog(Default::default(), options.sockets.clone()).unwrap();
    // Allow wire growth and admission headroom while the first lease is held.
    let room = Room::new(1 << 20, 8 << 20);
    let routes =
        mount(&host, Reader::catalog(room.clone()), guard).layer(middleware::from_fn(guest));
    let server = Server::open(routes, options).unwrap();
    let at = server.handle().address().unwrap();
    assert!(!matches!(at.port(), 3425 | 3430));
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .no_proxy()
        .build()
        .unwrap();
    let get = || http.get(format!("http://{at}/"));
    assert_eq!(get().send().await.unwrap().status(), 403);
    assert_eq!(
        http.get(format!("http://{at}/wrong"))
            .bearer_auth(&key)
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(get().bearer_auth(&key).send().await.unwrap().status(), 200);
    let lease = room.take(1 << 20).await.unwrap();
    let send = http
        .post(format!("http://{at}/v1/chat/completions"))
        .bearer_auth(&key)
        .body(vec![b'x'; 1 << 20])
        .send();
    let upload = tokio::spawn(send);
    tokio::time::timeout(Duration::from_secs(3), async {
        while room.usage().2 == 0 {
            assert!(!upload.is_finished(), "upload bypassed admission");
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let publish_settings = |ips: &str| {
        let place = Place::new("192.0.2.1:12345", None).unwrap();
        let mut next = policy(
            &place,
            Some(&GatewaySettings::default()),
            &Environment::default(),
        );
        next.allow = moepie_gateway::guard::allow::Allow::new(None, ips);
        publish.send_modify(|guard| guard.policy = Arc::new(next));
    };
    publish_settings("192.0.2.0/24");
    assert_eq!(get().bearer_auth(&key).send().await.unwrap().status(), 403);
    publish_settings("172.17.32.0/20");
    assert_eq!(get().send().await.unwrap().status(), 401);
    assert_eq!(room.usage().2, 1);
    drop(lease);
    assert_eq!(upload.await.unwrap().unwrap().status(), 400);
    assert_eq!(room.usage(), (0, 0, 0));
    for path in moepie_gateway::MODEL_PATHS
        .iter()
        .copied()
        .chain([crate::handover::RESTART, "/unregistered"])
    {
        let path = path
            .replace("{*id}", "m")
            .replace("{*call}", "m:generateContent");
        let reply = http.get(format!("http://{at}{path}")).send().await.unwrap();
        assert_eq!(reply.status(), 401, "{path}");
    }
    server.run(async {}, host.shutdown()).await.unwrap();
}
