//! Exercise the same outer router as production. Substitute only the facts
//! obtained from the accepted loopback socket, never an HTTP header.
use super::*;
use axum::extract::ConnectInfo;
use moepie_core::clock::SystemClock;
use moepie_gateway::guard::allow::{Wsl, WslKey};
use std::time::Duration;

async fn guest(mut request: Request, next: Next) -> Response {
    let facts = request.extensions_mut().get_mut::<Connection>().unwrap();
    assert!(facts.local.ip().is_loopback() && facts.peer.ip().is_loopback());
    facts.peer.set_ip("172.17.38.240".parse().unwrap());
    facts.local.set_ip("172.17.32.1".parse().unwrap());
    let peer = facts.peer;
    request.extensions_mut().insert(ConnectInfo(peer));
    next.run(request).await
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
    use std::cell::Cell;
    let at = "127.0.0.1:12345".parse().unwrap();
    let shared = Cell::new(false);
    for (name, open) in [("192.0.2.1:12345", true), ("127.0.0.1:12345", false)] {
        let place = Place::new(name, None).unwrap();
        let result = reload::publish_around(&place, || shared.set(open), async {
            assert!(shared.get());
            tokio::task::yield_now().await;
            assert!(shared.get());
            Ok(at)
        })
        .await;
        assert_eq!(result, Ok(at));
        assert_eq!(shared.get(), open);
    }
    let local = Place::new("127.0.0.1:12345", None).unwrap();
    let result = reload::publish_around(&local, || panic!("premature publication"), async {
        Err(Problem::Taken(12345))
    })
    .await;
    assert_eq!(result, Err(Problem::Taken(12345)));
}

#[tokio::test]
async fn socket_destination_and_peer_are_both_required_for_guest_access() {
    let dir = std::env::temp_dir().join(format!("moepie-guest-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let key = WslKey::provision(&dir).unwrap();
    let proof = WslKey::load(&dir).unwrap().unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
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
