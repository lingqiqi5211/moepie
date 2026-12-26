use super::*;

async fn crowded(room: std::sync::Arc<Room>, enc: &'static str, wire: Vec<u8>) {
    assert!(wire.len() < MIB);
    let soft = room.limits().0;
    let held = room.take(soft).await.unwrap();
    let reader = Reader::new(room.clone(), 2 * MIB);
    let mut waiting = Vec::new();
    for count in 1..=3 {
        let reader = reader.clone();
        let body = Body::from(wire.clone());
        let mut future = Box::pin(async move {
            reader
                .read(&mut header("content-encoding", enc), body)
                .await
        });
        for _ in 0..80 {
            assert!(poll!(&mut future).is_pending());
            if room.usage().2 == count {
                break;
            }
        }
        assert_eq!(room.usage().2, count);
        waiting.push(future);
    }
    let small = reader
        .read(&mut HeaderMap::new(), Body::from(vec![3; 100]))
        .await
        .unwrap();
    assert_eq!(small.as_ref(), &[3; 100]);
    drop(small);
    assert_eq!(room.usage(), (soft, 3 * wire.len(), 3));
    let tiny = reader
        .read(
            &mut header("content-encoding", "gzip"),
            Body::from(gzip(b"{}")),
        )
        .await
        .unwrap();
    assert_eq!(tiny, "{}");
    drop(tiny);
    drop(held);
    let first = waiting.remove(0).await.unwrap();
    assert_eq!(first.as_ref(), vec![7; 2 * MIB]);
    drop(waiting);
    assert_eq!(room.usage(), (2 * MIB, 2 * MIB, 0));
    drop(first);
    assert_eq!(room.usage(), (0, 0, 0));
}

#[tokio::test(start_paused = true)]
async fn queued_zstd() {
    let mut wire = zstd::stream::encode_all(&vec![7; 2 * MIB][..], 3).unwrap();
    assert_eq!(wire[4], 0);
    wire[5] = 0x98;
    let room = Room::for_memory(2048 * MIB);
    let held = room.take(MIB).await.unwrap();
    let reader = Reader::new(room.clone(), LIMIT);
    let mut h = header("content-encoding", "zstd");
    let mut waiting = Box::pin(reader.read(&mut h, Body::from(wire.clone())));
    assert!(poll!(&mut waiting).is_pending());
    assert_eq!(room.usage(), (MIB, wire.len(), 1));
    drop((waiting, held));
    crowded(room, "zstd", wire).await;
}

#[tokio::test(start_paused = true)]
async fn only_waiters_leave_headroom() {
    let room = Room::new(MIB, MIB);
    let reader = Reader::new(room.clone(), MIB);
    // The full budget is available when this upload can run immediately.
    let bytes = reader
        .read(&mut HeaderMap::new(), Body::from(vec![3; MIB]))
        .await
        .unwrap();
    assert_eq!(bytes.len(), MIB);
    assert_eq!(room.usage(), (MIB, MIB, 0));
    drop(bytes);
    let held = room.take(MIB).await.unwrap();
    let mut h = HeaderMap::new();
    let mut blocked = Box::pin(reader.read(&mut h, Body::from(vec![3; MIB])));
    assert!(matches!(
        poll!(&mut blocked),
        std::task::Poll::Ready(Err(Error::Full))
    ));
    drop(held);
    assert_eq!(room.usage(), (0, 0, 0));
}

#[tokio::test(start_paused = true)]
async fn expansion_respects_older_waiter() {
    let room = Room::new(2 * MIB, 6 * MIB);
    let first = room.take(MIB).await.unwrap();
    let mut older = Box::pin(room.take(2 * MIB));
    assert!(poll!(&mut older).is_pending());
    let mut small = room.take(100).await.unwrap();
    let mut promotion = Box::pin(small.account(MIB));
    assert!(poll!(&mut promotion).is_pending());
    assert_eq!(room.usage(), (MIB, 0, 2));
    drop(older);
    promotion.await.unwrap();
    assert_eq!(room.usage(), (2 * MIB, 0, 0));
    drop((small, first));
    assert_eq!(room.usage(), (0, 0, 0));
}

#[tokio::test(start_paused = true)]
async fn queued_wires_leave_space() {
    let room = Room::new(MIB, 4 * MIB);
    let reader = Reader::new(room.clone(), LIMIT);
    let first = room.take(MIB).await.unwrap();
    let mut waiters = Vec::new();
    for _ in 0..4 {
        let reader = reader.clone();
        let mut future = Box::pin(async move {
            reader
                .read(&mut HeaderMap::new(), Body::from(vec![1; MIB]))
                .await
        });
        match poll!(&mut future) {
            std::task::Poll::Pending => waiters.push(future),
            std::task::Poll::Ready(result) => assert_eq!(result, Err(Error::Full)),
        }
    }
    assert_eq!(room.usage(), (MIB, 2 * MIB, 2));
    let tiny = reader
        .read(&mut HeaderMap::new(), Body::from(vec![3; MIB - 1]))
        .await
        .unwrap();
    assert_eq!(tiny.len(), MIB - 1);
    drop((first, waiters, tiny));
    assert_eq!(room.usage(), (0, 0, 0));
}

#[tokio::test(start_paused = true)]
async fn repair_waits_with_wire_only() {
    let room = Room::new(4 * MIB, 16 * MIB);
    let reader = Reader::new(room.clone(), 3 * MIB);
    let mut raw = vec![0xff; 600 * 1024];
    raw[0] = b'[';
    let size = raw.len() * 3 - 2;
    for (enc, wire) in [
        ("gzip", gzip(&raw)),
        ("zstd", zstd::stream::encode_all(&raw[..], 3).unwrap()),
        ("identity", raw.clone()),
    ] {
        let held = room.take(4 * MIB).await.unwrap();
        let mut h = header("content-encoding", enc);
        let mut waiting = Box::pin(reader.read(&mut h, Body::from(wire.clone())));
        for _ in 0..64 {
            assert!(poll!(&mut waiting).is_pending());
            if room.usage().2 == 1 {
                break;
            }
        }
        assert_eq!(room.usage(), (4 * MIB, wire.len(), 1), "{enc}");
        drop(held);
        let repaired = waiting.await.unwrap();
        assert_eq!(repaired.len(), size);
        assert_eq!(&repaired[..4], "[�".as_bytes());
        assert_eq!(room.usage(), (size, size, 0));
        drop(repaired);
        assert_eq!(room.usage(), (0, 0, 0));
    }
}

#[tokio::test(start_paused = true)]
async fn fragmented_small_body_caps_spare_capacity() {
    let room = Room::new(4 * MIB, 16 * MIB);
    let reader = Reader::new(room.clone(), LIMIT);
    let small = reader
        .read(
            &mut HeaderMap::new(),
            chunks(vec![
                Bytes::from(vec![1; 600 * 1024]),
                Bytes::from(vec![2; 100 * 1024]),
            ]),
        )
        .await
        .unwrap();
    assert_eq!(small.len(), 700 * 1024);
    assert_eq!(room.usage(), (0, MIB, 0));
    drop(small);
    assert_eq!(room.usage(), (0, 0, 0));
}

#[tokio::test(start_paused = true)]
async fn queued_uploads_leave_decode_space() {
    let room = Room::new(4 * MIB, 16 * MIB);
    let reader = Reader::new(room.clone(), LIMIT);
    let held = room.take(4 * MIB).await.unwrap();
    let mut waiters = Vec::new();
    for _ in 0..16 {
        let reader = reader.clone();
        let mut future = Box::pin(async move {
            reader
                .read(&mut HeaderMap::new(), Body::from(vec![0; MIB]))
                .await
        });
        match poll!(&mut future) {
            std::task::Poll::Pending => waiters.push(future),
            std::task::Poll::Ready(result) => assert_eq!(result, Err(Error::Full)),
        }
    }
    assert_eq!(room.usage(), (4 * MIB, 9 * MIB, 9));
    let small = reader
        .read(
            &mut HeaderMap::new(),
            chunks(vec![
                Bytes::from(vec![1; MIB / 2]),
                Bytes::from(vec![2; 88 * 1024]),
            ]),
        )
        .await
        .unwrap();
    assert_eq!(small.len(), 600 * 1024);
    assert_eq!(small[MIB / 2], 2);
    drop(small);
    let wire = zstd::stream::encode_all(&b"{}"[..], 3).unwrap();
    let tiny = reader
        .read(&mut header("content-encoding", "zstd"), Body::from(wire))
        .await
        .unwrap();
    assert_eq!(tiny, "{}");
    drop((tiny, waiters, held));
    assert_eq!(room.usage(), (0, 0, 0));
}

#[tokio::test(start_paused = true)]
async fn queued_unknown_zstd() {
    let wire = zstd::stream::encode_all(&vec![7; 2 * MIB][..], 3).unwrap();
    crowded(Room::for_memory(2048 * MIB), "zstd", wire).await;
}

#[tokio::test(start_paused = true)]
async fn queued_gzip() {
    // Scale down the hard cap to expose the same problem with three waiters.
    crowded(Room::new(MIB, 5 * MIB), "gzip", gzip(&vec![7; 2 * MIB])).await;
}

#[tokio::test]
async fn repair_json() {
    let room = Room::for_memory(0);
    let reader = Reader::new(room.clone(), MIB);
    for (raw, expected) in [
        (&b"\t\n [\"\xc4\xe3\xba\xc3\"]"[..], "\t\n [\"����\"]"),
        (b"{\"x\":\"\xed\xa0\x80\xe4\xbd\"}", "{\"x\":\"�����\"}"),
        (
            br#"["\ud800\uD800\udc00\udfff"]"#,
            r#"["\ufffd\uD800\udc00\ufffd"]"#,
        ),
        (
            br#"["\\ud800\\\uDBff\u0041"]"#,
            r#"["\\ud800\\\ufffd\u0041"]"#,
        ),
        (br#"["\uDBFF\uDFFF\ud80\"#, r#"["\uDBFF\uDFFF\ud80\"#),
        (br#"{"x":"\ud800"#, r#"{"x":"\ufffd"#),
        ("[\"😀\\u0041\"]".as_bytes(), "[\"😀\\u0041\"]"),
    ] {
        let mut h = header("content-encoding", "gzip");
        let result = reader.read(&mut h, Body::from(gzip(raw))).await.unwrap();
        assert_eq!(result.as_ref(), expected.as_bytes());
        assert_eq!(h["content-length"], expected.len().to_string());
    }
    for ct in [
        "multipart/form-data; boundary=x",
        "audio/wav",
        "image/gif",
        "video/mpeg",
        "Application/Octet-Stream",
        "application/x-www-form-urlencoded",
    ] {
        let raw = b"{\xff";
        assert_eq!(
            reader
                .read(&mut header("content-type", ct), Body::from(&raw[..]))
                .await
                .unwrap()
                .as_ref(),
            raw
        );
    }
    assert_eq!(
        reader
            .read(&mut HeaderMap::new(), Body::from(&b"RIFF\xff"[..]))
            .await
            .unwrap()
            .as_ref(),
        b"RIFF\xff"
    );
    assert_eq!(room.usage(), (0, 0, 0));
}

#[tokio::test(start_paused = true)]
async fn repair_limits() {
    for (limit, hard, error) in [(3, 10, Error::TooLarge), (4, 5, Error::Full)] {
        let room = Room::new(MIB, hard);
        let reader = Reader::new(room.clone(), limit);
        assert_eq!(
            reader
                .read(&mut HeaderMap::new(), Body::from(&b"{\xff"[..]))
                .await,
            Err(error)
        );
        assert_eq!(room.usage(), (0, 0, 0));
    }
    let room = Room::new(MIB, 5 * MIB);
    let mut raw = vec![0xff; MIB / 2];
    raw[0] = b'[';
    let reader = Reader::new(room.clone(), 2 * MIB);
    let result = reader
        .read(&mut HeaderMap::new(), Body::from(raw))
        .await
        .unwrap();
    assert_eq!(result.len(), 3 * MIB / 2 - 2);
    assert_eq!(room.usage(), (result.len(), result.len(), 0));
}
