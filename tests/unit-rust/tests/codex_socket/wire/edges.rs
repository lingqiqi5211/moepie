use super::*;

#[tokio::test]
async fn only_configured_posts() {
    let site = Site::new().await;
    let other = Site::new().await;
    for n in 0..7 {
        let mut t = site.turn(FIRST);
        match n {
            0 => *t.request.method_mut() = Method::GET,
            1 => t.endpoint = &other.url,
            2 => t.request.url_mut().set_path("/models"),
            3 => *t.request.body_mut() = None,
            4 => *t.request.body_mut() = Some(r#"{"stream":false}"#.into()),
            _ => {
                t.request.headers_mut().insert(
                    "content-encoding",
                    if n == 5 { "gzip" } else { "zstd" }.parse().unwrap(),
                );
            }
        }
        let reply = timeout(
            Duration::from_secs(1),
            site.transport.send(t, |r| async move {
                assert_eq!(r.headers()["chatgpt-account-id"], "fake-seat");
                Ok(axum::http::Response::new("original".to_owned()).into())
            }),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(reply.sent, Sent::Http(Failure::Ineligible));
        assert_eq!(reply.response.text().await.unwrap(), "original");
    }
    let mut t = site.turn(FIRST);
    t.request.url_mut().set_fragment(Some("private"));
    let failure = site
        .transport
        .send(t, |_| async { panic!("denied destination was retried") })
        .await
        .err()
        .unwrap();
    assert_eq!(failure, Failure::Policy);
    assert_eq!(failure.to_string(), "Codex transport Policy");
}

#[tokio::test]
async fn bad_upgrade() {
    for mode in 0..6 {
        let site = Site::new().await;
        let server = async {
            let (mut sock, _, h) = site.accept().await;
            let key = derive_accept_key(h["sec-websocket-key"].as_bytes());
            let accept = if mode == 0 { "wrong" } else { &key };
            let connection = if mode == 1 { "other" } else { "upgrade" };
            let protocol = if mode == 2 { "other" } else { "websocket" };
            let extra = match mode {
                3 => "Sec-WebSocket-Extensions: permessage-deflate\r\n".to_owned(),
                4 => "Sec-WebSocket-Protocol: unrequested\r\n".to_owned(),
                5 => format!("Sec-WebSocket-Accept: {key}\r\n"),
                _ => String::new(),
            };
            let reply = format!(
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: {protocol}\r\nConnection: {connection}\r\nSec-WebSocket-Accept: {accept}\r\n{extra}\r\n"
            );
            sock.write_all(reply.as_bytes()).await.unwrap();
            drop(sock);
            site.post(FIRST).await;
        };
        let (r, ()) = site.both(site.send(site.turn(FIRST)), server).await;
        assert_eq!(r.sent, Sent::Http(Failure::Protocol));
        assert_eq!(r.response.text().await.unwrap(), "post");
    }
}

#[tokio::test]
async fn eight_skipped_frames_commit_the_stream() {
    let site = Site::new().await;
    let (ready, wait) = tokio::sync::oneshot::channel();
    site.both(
        async {
            let reply = site.send(site.turn(FIRST)).await;
            assert_eq!(reply.response.status(), 200);
            ready.send(()).unwrap();
            assert!(reply.response.bytes().await.is_err());
        },
        async {
            let (mut peer, _) = site.upgrade().await;
            peer.recv().await;
            for _ in 0..8 {
                peer.send(r#"{"type":"responsesapi.websocket_timing"}"#)
                    .await;
            }
            wait.await.unwrap();
            peer.close(CloseCode::Size).await;
        },
    )
    .await;
    assert_eq!(site.transport.idle(), 0);
    site.transport.shutdown().await;
}

#[tokio::test]
async fn hold_reads_complete_and_cut_streams() {
    use moepie_gateway::hold::{Ended, Failed, Held, HoldRules, KeepAlive, hold};
    use moepie_protocol::Protocol;
    for complete in [true, false] {
        let site = Site::new().await;
        site.both(
            async {
                let rules = HoldRules::new(Protocol::Responses, tokio::time::Instant::now());
                let reply = site.send(site.turn(FIRST)).await;
                let held = hold(reply.response, rules, &mut KeepAlive::default()).await;
                let Held::Ready(pass) = held else {
                    panic!("missing delta")
                };
                assert!(pass.streaming);
                let (tx, rx) = tokio::sync::oneshot::channel();
                let body = pass.into_body(move |outcome| assert!(tx.send(outcome).is_ok()));
                let bytes = axum::body::to_bytes(body, 4096).await.unwrap();
                assert!(std::str::from_utf8(&bytes).unwrap().contains(DELTA));
                let outcome = rx.await.unwrap();
                if complete {
                    assert_eq!(outcome.ended, Ended::Complete);
                } else {
                    assert_eq!(outcome.ended, Ended::Failed);
                    assert_eq!(outcome.failure.unwrap().kind, Failed::Cut);
                }
                site.transport.shutdown().await;
            },
            async {
                let (mut peer, _) = site.upgrade().await;
                peer.recv().await;
                peer.send(DELTA).await;
                if complete {
                    peer.send(DONE).await;
                    peer.gone().await;
                }
            },
        )
        .await;
    }
}

#[tokio::test]
async fn idle_timing_and_ping() {
    let site = Site::new().await;
    site.both(
        async {
            let r = site.send(site.turn(FIRST)).await;
            assert!(r.response.text().await.unwrap().contains(DONE));
        },
        async {
            let (mut peer, _) = site.upgrade().await;
            peer.recv().await;
            peer.send(DONE).await;
            peer.send(r#"{"type":"responsesapi.websocket_timing"}"#)
                .await;
            peer.0.send(Message::Ping(vec![9].into())).await.unwrap();
            assert_eq!(
                peer.0.next().await.unwrap().unwrap(),
                Message::Pong(vec![9].into())
            );
            assert_eq!(site.transport.idle(), 1);
            site.transport.shutdown().await;
            peer.gone().await;
        },
    )
    .await;
}

#[tokio::test]
async fn terminal_without_history() {
    for (first, last) in [
        (DELTA, r#"{"type":"response.failed","response":{"id":"r"}}"#),
        (DELTA, r#"{"type":"response.incomplete"}"#),
        (DELTA, r#"{"type":"response.done"}"#),
        (DELTA, r#"{"type":"error","status":429}"#),
        (
            DELTA,
            r#"{"type":"response.completed","response":{"id":""}}"#,
        ),
        (r#"{"type":"response.output_item.done","item":false}"#, DONE),
    ] {
        let site = Site::new().await;
        site.both(
            async {
                let r = site.send(site.turn(FIRST)).await;
                assert_eq!(r.response.status(), 200);
                let body = r.response.text().await.unwrap();
                assert!(body.contains(first) && body.ends_with(&format!("data: {last}\n\n")));
                assert_eq!(site.transport.idle(), 0);
            },
            async {
                let (mut peer, _) = site.upgrade().await;
                peer.recv().await;
                peer.send(first).await;
                peer.send(last).await;
                peer.gone().await;
            },
        )
        .await;
    }
}

#[tokio::test(start_paused = true)]
async fn timed_out_handshake_and_expiry() {
    let active = tokio::spawn(async {
        loop {
            tokio::task::yield_now().await;
        }
    });
    let site = Site::new().await;
    let (r, ()) = tokio::join!(site.send(site.turn(FIRST)), async {
        let (mut sock, _, _) = site.accept().await;
        advance(Duration::from_secs(30)).await;
        assert_eq!(sock.read(&mut [0]).await.unwrap_or(0), 0);
        site.post(FIRST).await;
    });
    assert_eq!(r.sent, Sent::Http(Failure::Timeout));
    advance(Duration::from_secs(599)).await;
    let (r, ()) = site
        .both(site.send(site.turn(FIRST)), site.post(FIRST))
        .await;
    assert_eq!(r.sent, Sent::Http(Failure::Bypass));
    advance(Duration::from_secs(1)).await;
    let (mut r, mut peer) = site
        .both(site.send(site.turn(FIRST)), async {
            let (mut peer, _) = site.upgrade().await;
            peer.recv().await;
            peer.send(DELTA).await;
            peer
        })
        .await;
    assert!(
        r.response
            .chunk()
            .await
            .unwrap()
            .unwrap()
            .ends_with(b"\n\n")
    );
    tokio::task::yield_now().await;
    advance(Duration::from_secs(300)).await;
    peer.gone().await;
    assert!(r.response.chunk().await.is_err());
    site.transport.shutdown().await;
    active.abort();
    let _ = active.await;
}
