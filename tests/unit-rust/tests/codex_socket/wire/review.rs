use super::*;

fn frame(opcode: u8, body: &[u8]) -> Vec<u8> {
    assert!(body.len() < 126);
    [&[opcode, body.len() as u8][..], body].concat()
}

#[tokio::test]
async fn queued_data_before_checkout() {
    for extra in [
        frame(0x81, br#"{"type":"response.done"}"#),
        frame(0x81, DELTA.as_bytes()),
        frame(0x88, &1000u16.to_be_bytes()),
    ] {
        let site = Site::new().await;
        let (first, mut old) = site
            .both(site.send(site.turn(FIRST)), async {
                let (mut p, _) = site.upgrade().await;
                p.recv().await;
                let packet = [frame(0x81, DONE.as_bytes()), extra].concat();
                p.0.get_mut().write_all(&packet).await.unwrap();
                p
            })
            .await;
        assert!(first.response.text().await.unwrap().contains(DONE));
        // No yield between completion and checkout. The idle worker sees both
        // a pending checkout and another frame in the same transport read.
        let (next, ()) = site
            .both(site.send(site.turn(SECOND)), async {
                old.gone().await;
                let (mut fresh, _) = site.upgrade().await;
                assert!(!fresh.recv().await.contains("previous_response_id"));
                fresh.send(DONE).await;
            })
            .await;
        assert_eq!(
            next.response.text().await.unwrap(),
            format!("event: response.completed\ndata: {DONE}\n\n")
        );
        site.transport.shutdown().await;
    }
}

#[tokio::test]
async fn clean_checkout_after_buffered_timing() {
    let site = Site::new().await;
    let (first, mut peer) = site
        .both(site.send(site.turn(FIRST)), async {
            let (mut peer, _) = site.upgrade().await;
            peer.recv().await;
            let timing = br#"{"type":"responsesapi.websocket_timing"}"#;
            let mut packet = frame(0x81, DONE.as_bytes());
            for _ in 0..8 {
                packet.extend(frame(0x81, timing));
            }
            peer.0.get_mut().write_all(&packet).await.unwrap();
            peer
        })
        .await;
    assert!(first.response.text().await.unwrap().contains(DONE));
    let (next, ()) = site
        .both(site.send(site.turn(FIRST)), async {
            assert!(peer.recv().await.contains("previous_response_id"));
            peer.send(r#"{"type":"codex.response.metadata","headers":{"x-turn":"next"}}"#)
                .await;
            peer.send(DONE).await;
        })
        .await;
    assert_eq!(next.response.headers()["x-turn"], "next");
    assert!(next.response.text().await.unwrap().contains(DONE));
    site.transport.shutdown().await;
    peer.gone().await;
}

#[tokio::test]
async fn unusual_fields_are_transparent() {
    let site = Site::new().await;
    let frames = [
        r#"{"type":null,"x":1}"#,
        r#"{"type":"custom","response":"ok"}"#,
        r#"{"type":"response.completed","response":{"id":123}}"#,
    ];
    let (r, mut peer) = site
        .both(
            async {
                let r = site
                    .transport
                    .send(site.turn(FIRST), |_| async { Err(Failure::Network) })
                    .await
                    .unwrap();
                r.response.text().await.unwrap()
            },
            async {
                let (mut peer, _) = site.upgrade().await;
                peer.recv().await;
                for raw in frames {
                    peer.send(raw).await;
                }
                peer
            },
        )
        .await;
    assert_eq!(
        r,
        format!(
            "data: {}\n\nevent: custom\ndata: {}\n\nevent: response.completed\ndata: {}\n\n",
            frames[0], frames[1], frames[2]
        )
    );
    let (reply, ()) = site
        .both(site.send(site.turn(FIRST)), async {
            assert!(
                peer.recv()
                    .await
                    .contains(r#""previous_response_id":"123""#)
            );
            peer.send(DONE).await;
        })
        .await;
    assert!(reply.response.text().await.unwrap().contains(DONE));
    site.transport.shutdown().await;
}

#[tokio::test]
async fn error_status_with_non_object_response() {
    let site = Site::new().await;
    let (r, ()) = site
        .both(
            site.transport
                .send(site.turn(FIRST), |_| async { Err(Failure::Network) }),
            async {
                let (mut peer, _) = site.upgrade().await;
                peer.recv().await;
                peer.send(
                    r#"{"type":"error","status":429,"response":false,"error":{"code":"quota"}}"#,
                )
                .await;
            },
        )
        .await;
    let reply = r.unwrap().response;
    assert_eq!(reply.status(), 429);
    assert_eq!(reply.text().await.unwrap(), r#"{"error":{"code":"quota"}}"#);
}

#[tokio::test]
async fn fragmented_utf8_and_active_control_frames() {
    let site = Site::new().await;
    site.both(
        async {
            let mut r = site.send(site.turn(FIRST)).await.response;
            for _ in 0..2 {
                assert_eq!(
                    r.chunk().await.unwrap().unwrap(),
                    format!("event: response.output_text.delta\ndata: {DELTA}\n\n")
                );
            }
            assert_eq!(
                r.text().await.unwrap(),
                format!("event: response.completed\ndata: {DONE}\n\n")
            );
            site.transport.shutdown().await;
        },
        async {
            let (mut p, _) = site.upgrade().await;
            p.recv().await;
            p.send(DELTA).await;
            let split = DELTA.find('你').unwrap() + 1;
            let (left, right) = DELTA.as_bytes().split_at(split);
            let packet = [frame(0x01, left), frame(0x8a, b"ok"), frame(0x89, b"alive")].concat();
            p.0.get_mut().write_all(&packet).await.unwrap();
            assert_eq!(
                p.0.next().await.unwrap().unwrap(),
                Message::Pong(b"alive".to_vec().into())
            );
            p.0.get_mut().write_all(&frame(0x80, right)).await.unwrap();
            p.send(DONE).await;
            p.gone().await;
        },
    )
    .await;
}

#[tokio::test]
async fn invalid_wire_messages() {
    // Advertise a frame one byte above the gateway limit without allocating it.
    let huge = [&[0x81, 127][..], &((512u64 << 20) + 1).to_be_bytes()].concat();
    for (bad, expected) in [
        (huge, Failure::Cut),
        (frame(0x81, b"\xff"), Failure::Cut),
        (frame(0x81, br#"{"a":1}{"b":2}"#), Failure::Protocol),
    ] {
        for started in [false, true] {
            let site = Site::new().await;
            site.both(
                async {
                    let r = site.send(site.turn(FIRST)).await;
                    if started {
                        let mut reply = r.response;
                        assert_eq!(
                            reply.chunk().await.unwrap().unwrap(),
                            format!("event: response.output_text.delta\ndata: {DELTA}\n\n")
                        );
                        assert!(reply.chunk().await.is_err());
                    } else {
                        assert_eq!(r.sent, Sent::Http(expected));
                        assert_eq!(r.response.text().await.unwrap(), "post");
                    }
                    assert_eq!(site.transport.idle(), 0);
                    site.transport.shutdown().await;
                },
                async {
                    let (mut p, _) = site.upgrade().await;
                    p.recv().await;
                    if started {
                        p.send(DELTA).await;
                    }
                    p.0.get_mut().write_all(&bad).await.unwrap();
                    // The peer stays open. A truncated payload or peer EOF must not
                    // be what causes the oversized length to be rejected.
                    p.gone().await;
                    if !started {
                        site.post(FIRST).await;
                    }
                },
            )
            .await;
        }
    }
}

#[tokio::test]
async fn proxy_only_scopes_handshake_refusals() {
    for too_big in [false, true] {
        let site = Site::new().await;
        let proxy_a = Site::new().await;
        let proxy_b = Site::new().await;
        let mut dest = site.url.clone();
        // Both explicit proxies terminate the exchange here. No DNS is needed.
        dest.set_host(Some("codex.invalid")).unwrap();
        let proxy_url = |s: &Site| s.url.origin().ascii_serialization();
        let a = proxy_url(&proxy_a);
        let b = proxy_url(&proxy_b);
        for (n, (proxy, remote)) in [(&a, &proxy_a), (&a, &proxy_a), (&b, &proxy_b)]
            .into_iter()
            .enumerate()
        {
            let mut t = site.turn(FIRST);
            t.endpoint = &dest;
            *t.request.url_mut() = dest.clone();
            t.proxy = Some(proxy);
            let server = async {
                if n == 0 && !too_big {
                    let (mut conn, line, _) = remote.accept().await;
                    assert!(line.starts_with("GET "));
                    conn.write_all(
                        b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .await
                    .unwrap();
                } else if n == 0 || (n == 2 && !too_big) {
                    let (mut p, _) = remote.upgrade_at(dest.as_str()).await;
                    p.recv().await;
                    if n == 2 {
                        p.send(DONE).await;
                        return;
                    }
                    p.close(CloseCode::Size).await;
                }
            };
            let (r, ()) = site
                .both(
                    site.transport.send(t, |r| async move {
                        assert!(too_big || n != 2, "proxy B inherited proxy A's refusal");
                        assert_eq!(r.body().unwrap().as_bytes().unwrap(), FIRST.as_bytes());
                        Ok(axum::http::Response::new("post".to_owned()).into())
                    }),
                    server,
                )
                .await;
            let r = r.unwrap();
            if n == 2 && !too_big {
                assert!(r.response.text().await.unwrap().contains(DONE));
            } else {
                assert_eq!(
                    r.sent,
                    Sent::Http(if too_big {
                        Failure::TooBig
                    } else if n == 0 {
                        Failure::Handshake(403)
                    } else {
                        Failure::Bypass
                    })
                );
            }
        }
        site.transport.shutdown().await;
    }
}
