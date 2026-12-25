use super::*;

async fn whole(site: &Site, t: Turn<'_>) -> Peer {
    let (r, mut p) = site
        .both(site.send(t), async {
            let (mut p, _) = site.upgrade().await;
            let raw = p.recv().await;
            assert!(!raw.contains("previous_response_id"));
            p.send(DONE).await;
            p
        })
        .await;
    assert!(r.response.text().await.unwrap().contains(DONE));
    p.0.flush().await.unwrap();
    p
}

#[tokio::test]
async fn reuse_and_retry() {
    for fail_fresh in [false, true] {
        let site = Site::new().await;
        let client = async {
            let a = site.send(site.turn(FIRST)).await;
            assert!(a.response.text().await.unwrap().contains(ITEM));
            let b = site.send(site.turn(SECOND)).await;
            assert!(b.response.text().await.unwrap().contains(DONE));
            let last = site.send(site.turn(SECOND)).await;
            if fail_fresh {
                assert_eq!(last.sent, Sent::Http(Failure::Cut));
                assert_eq!(last.response.text().await.unwrap(), "post");
            } else {
                assert!(last.response.text().await.unwrap().contains(DONE));
            }
            site.transport.shutdown().await;
            (a.sent, b.sent)
        };
        let server = async {
            let (mut peer, _) = site.upgrade().await;
            let first = peer.recv().await;
            peer.send(ITEM).await;
            peer.send(DONE).await;
            let second = peer.recv().await;
            assert_eq!(
                second,
                r#"{"type":"response.create","previous_response_id":"r1","stream":true,"input":[{"q":"y"}]}"#
            );
            peer.send(DONE).await;
            let third = peer.recv().await;
            assert!(third.contains(r#""input":[]"#));
            if fail_fresh {
                drop(peer);
            } else {
                peer.send(r#"{"type":"error","status":400,"error":{"code":"previous_response_not_found"}}"#).await;
                peer.gone().await;
            }
            let (mut fresh, _) = site.upgrade().await;
            let msg = fresh.recv().await;
            assert_eq!(
                msg,
                format!("{{\"type\":\"response.create\",{}", &SECOND[1..])
            );
            if fail_fresh {
                drop(fresh);
                site.post(SECOND).await;
            } else {
                fresh.send(DONE).await;
                fresh.gone().await;
            }
            (first.len(), second.len())
        };
        let ((first, second), (a, b)) = site.both(client, server).await;
        assert_eq!(first, Sent::Socket { bytes: a });
        assert_eq!(second, Sent::Socket { bytes: b });
    }
}

#[tokio::test]
async fn changed_history_uses_whole_message_on_same_socket() {
    let site = Site::new().await;
    let mut peer = whole(&site, site.turn(FIRST)).await;
    let changed = FIRST.replace("\"x\"", "\"edited\"");
    let (reply, sent) = site
        .both(site.send(site.turn(&changed)), async {
            let msg = peer.recv().await;
            assert_eq!(
                msg,
                r#"{"type":"response.create","stream":true,"input":[{"q":"edited"}]}"#
            );
            peer.send(DONE).await;
            msg.len()
        })
        .await;
    assert_eq!(reply.sent, Sent::Socket { bytes: sent });
    assert!(reply.response.text().await.unwrap().contains(DONE));
    site.transport.shutdown().await;
    peer.gone().await;
}

#[tokio::test]
async fn ready_before_terminal_wake() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::task::{Context, Wake, Waker};
    struct Observer(Arc<Site>, AtomicUsize);
    impl Wake for Observer {
        fn wake(self: Arc<Self>) {
            self.1.store(self.0.transport.idle(), Ordering::SeqCst);
        }
    }
    let site = Arc::new(Site::new().await);
    let (r, mut peer) = site
        .both(site.send(site.turn(FIRST)), async {
            let (mut p, _) = site.upgrade().await;
            p.recv().await;
            p.send(DELTA).await;
            p
        })
        .await;
    let mut response = r.response;
    assert!(response.chunk().await.unwrap().unwrap().ends_with(b"\n\n"));
    let observer = Arc::new(Observer(site.clone(), AtomicUsize::new(2)));
    let waker = Waker::from(observer.clone());
    let mut next = std::pin::pin!(response.chunk());
    assert!(
        next.as_mut()
            .poll(&mut Context::from_waker(&waker))
            .is_pending()
    );
    peer.send(DONE).await;
    timeout(Duration::from_secs(2), async {
        while observer.1.load(Ordering::SeqCst) == 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(observer.1.load(Ordering::SeqCst), 1);
    assert!(next.await.unwrap().unwrap().ends_with(b"\n\n"));
    site.transport.shutdown().await;
    peer.gone().await;
}

#[tokio::test]
async fn size_hint() {
    let site = Site::new().await;
    let big = SECOND.replace("reply", &"x".repeat(256));
    for (n, raw) in [SECOND, SECOND, &big].into_iter().enumerate() {
        let (r, ()) = site
            .both(site.send(site.turn(raw)), async {
                if n == 0 {
                    let (mut peer, _) = site.upgrade().await;
                    peer.recv().await;
                    peer.close(CloseCode::Size).await;
                }
                site.post(raw).await;
            })
            .await;
        assert_eq!(r.sent, Sent::Http(Failure::TooBig));
        assert_eq!(r.response.text().await.unwrap(), "post");
    }
    let mut peer = whole(&site, site.turn(FIRST)).await;
    site.transport.shutdown().await;
    peer.gone().await;
}

#[tokio::test]
async fn silent_close() {
    let site = Site::new().await;
    let peer = whole(&site, site.turn(FIRST)).await;
    assert_eq!(site.transport.idle(), 1);
    drop(peer);
    timeout(Duration::from_secs(3), async {
        while site.transport.idle() != 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let mut other = whole(&site, site.turn(SECOND)).await;
    site.transport.shutdown().await;
    other.gone().await;
}

#[tokio::test]
async fn identity() {
    let site = Site::new().await;
    let mut peers = vec![whole(&site, site.turn(FIRST)).await];
    for key in [
        "authorization",
        "chatgpt-account-id",
        "session-id",
        "thread-id",
        "x-openai-subagent",
        "x-codex-parent-thread-id",
        "caller",
        "account",
        "proxy",
    ] {
        let mut t = site.turn(FIRST);
        match key {
            "caller" => t.gateway_key = "different",
            "account" => t.account = "different",
            "proxy" => t.proxy = Some("direct"),
            _ => {
                t.request
                    .headers_mut()
                    .insert(key, "other".parse().unwrap());
            }
        }
        peers.push(whole(&site, t).await);
    }
    let mut t = site.turn(FIRST);
    t.request.headers_mut().remove("session-id");
    let mut peer = whole(&site, t).await;
    timeout(Duration::from_secs(2), peer.gone()).await.unwrap();
    for sid in ["one", "two"] {
        let mut t = site.turn(&format!("{{\"prompt_cache_key\":\"{sid}\",{}", &FIRST[1..]));
        t.request.headers_mut().remove("session-id");
        peers.push(whole(&site, t).await);
    }
    assert_eq!(site.transport.idle(), peers.len());
    site.transport.shutdown().await;
    assert_eq!(site.transport.idle(), 0);
    for mut peer in peers {
        peer.gone().await;
    }
}

#[tokio::test]
async fn exclusive() {
    let site = Site::new().await;
    let mut existing = whole(&site, site.turn(FIRST)).await;
    site.both(
        async {
            let (a, b) = tokio::join!(site.send(site.turn(SECOND)), site.send(site.turn(SECOND)));
            assert!(a.response.text().await.unwrap().contains(DONE));
            assert!(b.response.text().await.unwrap().contains(DONE));
            assert_eq!(site.transport.idle(), 1);
            site.transport.shutdown().await;
        },
        async {
            let (mut fresh, _) = site.upgrade().await;
            assert!(existing.recv().await.contains("previous_response_id"));
            assert!(!fresh.recv().await.contains("previous_response_id"));
            existing.send(DONE).await;
            fresh.send(DONE).await;
            existing.gone().await;
            fresh.gone().await;
        },
    )
    .await;
}

#[tokio::test]
async fn capacity() {
    let site = Site::new().await;
    let mut peers = Vec::new();
    for n in 0..33 {
        let mut t = site.turn(FIRST);
        t.request.headers_mut().insert("session-id", n.into());
        peers.push(whole(&site, t).await);
    }
    assert_eq!(site.transport.idle(), 32);
    timeout(Duration::from_secs(2), peers[0].gone())
        .await
        .unwrap();
    site.transport.shutdown().await;
    for peer in &mut peers[1..] {
        peer.gone().await;
    }
}

#[tokio::test(start_paused = true)]
async fn expires() {
    let active = tokio::spawn(async {
        loop {
            tokio::task::yield_now().await;
        }
    });
    let site = Site::new().await;
    let mut peer = whole(&site, site.turn(FIRST)).await;
    advance(Duration::from_secs(599)).await;
    assert_eq!(site.transport.idle(), 1);
    advance(Duration::from_secs(1)).await;
    peer.gone().await;
    assert_eq!(site.transport.idle(), 0);
    let mut peer = whole(&site, site.turn(FIRST)).await;
    for _ in 0..6 {
        advance(Duration::from_secs(540)).await;
        let (r, ()) = site
            .both(site.send(site.turn(FIRST)), async {
                assert!(peer.recv().await.contains("previous_response_id"));
                peer.send(DONE).await;
            })
            .await;
        assert!(r.response.text().await.unwrap().contains(DONE));
    }
    advance(Duration::from_secs(60)).await;
    peer.gone().await;
    assert_eq!(site.transport.idle(), 0);
    site.transport.shutdown().await;
    active.abort();
    let _ = active.await;
}

#[tokio::test]
async fn cancel_and_shutdown() {
    for mode in 0..4 {
        let site = Site::new().await;
        let (signal, rx) = tokio::sync::oneshot::channel();
        site.both(
            async {
                if mode < 2 {
                    tokio::select! {
                        _=rx=>(),
                        _=site.send(site.turn(FIRST))=>panic!("send completed before cancellation"),
                    }
                } else {
                    let r = site.send(site.turn(FIRST)).await;
                    if mode == 2 {
                        drop(r);
                    } else {
                        site.transport.shutdown().await;
                        assert!(r.response.bytes().await.is_err());
                    }
                }
                site.transport.shutdown().await;
                assert!(matches!(
                    site.transport
                        .send(site.turn(FIRST), |_| async { panic!() })
                        .await,
                    Err(Failure::Shutdown)
                ));
            },
            async {
                if mode == 0 {
                    let (mut sock, _, _) = site.accept().await;
                    signal.send(()).unwrap();
                    assert_eq!(sock.read(&mut [0]).await.unwrap_or(0), 0);
                } else {
                    let (mut peer, _) = site.upgrade().await;
                    peer.recv().await;
                    if mode == 1 {
                        signal.send(()).unwrap();
                    } else {
                        peer.send(DELTA).await;
                    }
                    peer.gone().await;
                }
            },
        )
        .await;
    }
}
