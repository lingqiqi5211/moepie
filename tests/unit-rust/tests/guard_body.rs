#[path = "../../../crates/moepie-gateway/src/body.rs"]
pub mod body;
#[path = "../../../crates/moepie-gateway/src/guard.rs"]
pub mod guard;
use axum::{
    Router,
    body::{Body, Bytes},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::post,
};
use body::{
    Error, LIMIT, Reader,
    room::{Room, THRESHOLD as MIB},
};
use futures_util::{StreamExt, poll, stream};
use std::{io::Write, time::Duration};
use tokio::time::{Instant, advance};
#[path = "guard/intake.rs"]
mod intake;

fn header(name: &'static str, v: &str) -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert(name, v.parse().unwrap());
    h
}
fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut w = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    w.write_all(bytes).unwrap();
    w.finish().unwrap()
}
fn chunks(parts: Vec<Bytes>) -> Body {
    Body::from_stream(stream::iter(parts.into_iter().map(Ok::<_, std::io::Error>)))
}
#[tokio::test(start_paused = true)]
async fn fifo_and_cancellation() {
    let room = Room::new(4 * MIB, 20 * MIB);
    let first = room.take(3 * MIB).await.unwrap();
    let mut big = Box::pin(room.take(6 * MIB));
    let mut small = Box::pin(room.take(MIB));
    assert!(poll!(&mut big).is_pending());
    assert!(poll!(&mut small).is_pending());
    let no_charge = room.take(MIB - 1).await.unwrap();
    assert_eq!(room.usage(), (3 * MIB, 0, 2));
    drop(no_charge);
    drop(big);
    let second = small.await.unwrap();
    assert_eq!(room.usage(), (4 * MIB, 0, 0));
    let mut big = Box::pin(room.take(6 * MIB));
    assert!(poll!(&mut big).is_pending());
    drop(first);
    assert!(poll!(&mut big).is_pending());
    drop(second);
    let big = big.await.unwrap();
    assert_eq!(room.usage(), (6 * MIB, 0, 0));
    let mut small = Box::pin(room.take(MIB));
    assert!(poll!(&mut small).is_pending());
    drop(big);
    let small = small.await.unwrap();
    assert_eq!(room.usage(), (MIB, 0, 0));
    drop(small);
    let head = room.take(4 * MIB).await.unwrap();
    let mut queue = vec![];
    for _ in 0..1024 {
        let mut fut = Box::pin(room.take(MIB));
        assert!(poll!(&mut fut).is_pending());
        queue.push(fut);
    }
    assert_eq!(room.take(MIB).await.err(), Some(Error::Full));
    drop(queue);
    drop(head);
    assert_eq!(room.usage(), (0, 0, 0));
}
#[tokio::test(start_paused = true)]
async fn wait_limit() {
    assert_eq!(Room::for_memory(1670 * MIB).limits().0, 64 * MIB);
    assert_eq!(Room::for_memory(8192 * MIB).limits().0, 256 * MIB);
    assert_eq!(Room::for_memory(0).limits().1, 3 * LIMIT + 16 * MIB);
    let room = Room::new(MIB, 4 * MIB);
    let reader = Reader::new(room.clone(), LIMIT);
    let first = room.take(MIB).await.unwrap();
    let start = Instant::now();
    let mut h = HeaderMap::new();
    let mut fut = Box::pin(reader.read(&mut h, Body::from(vec![1; MIB])));
    assert!(poll!(&mut fut).is_pending());
    assert_eq!(room.usage(), (MIB, MIB, 1));
    advance(Duration::from_secs(99)).await;
    assert!(poll!(&mut fut).is_pending());
    let error = fut.await.unwrap_err();
    assert_eq!(Instant::now() - start, Duration::from_secs(100));
    assert_eq!(error, Error::Full);
    let reply = error.into_response();
    assert_eq!(reply.status(), 503);
    assert_eq!(reply.headers()["connection"], "close");
    assert_eq!(room.usage(), (MIB, 0, 0));
    drop(first);
    assert_eq!(room.usage(), (0, 0, 0));
}
#[tokio::test(start_paused = true)]
async fn expansion() {
    let room = Room::new(4 * MIB, 10 * MIB);
    let mut first = room.take(2 * MIB).await.unwrap();
    let mut second = room.take(2 * MIB).await.unwrap();
    let mut next = Box::pin(room.take(MIB));
    assert!(poll!(&mut next).is_pending());
    first.account(6 * MIB).await.unwrap();
    first.account(MIB).await.unwrap();
    second.account(4 * MIB).await.unwrap();
    assert_eq!(room.usage(), (10 * MIB, 0, 1));
    assert_eq!(second.account(4 * MIB + 1).await, Err(Error::Full));
    drop(first);
    assert!(poll!(&mut next).is_pending());
    drop(second);
    drop(next.await.unwrap());
    assert_eq!(room.take(11 * MIB).await.err(), Some(Error::Full));
    let data = vec![9; MIB + 1];
    let reader = Reader::new(room.clone(), LIMIT);
    let mut h = header("content-encoding", "gzip");
    let result = reader.read(&mut h, Body::from(gzip(&data))).await.unwrap();
    assert_eq!(result.as_ref(), data);
    assert_eq!(room.usage(), (MIB + 1, 2 * MIB, 0));
    let retained = result.slice(1..);
    drop(result);
    assert_eq!(room.usage().0, MIB + 1);
    drop(retained);
    assert_eq!(room.usage(), (0, 0, 0));
    let room = Room::new(2 * MIB, 7);
    let reader = Reader::new(room.clone(), LIMIT);
    let tiny = reader
        .read(&mut HeaderMap::new(), Body::from("abc"))
        .await
        .unwrap();
    assert_eq!(room.usage(), (0, 3, 0));
    assert_eq!(
        reader
            .read(&mut HeaderMap::new(), Body::from("12345"))
            .await,
        Err(Error::Full)
    );
    drop(tiny);
    assert_eq!(
        reader
            .read(
                &mut HeaderMap::new(),
                chunks(vec![Bytes::from_static(b"abc"), Bytes::from_static(b"d")])
            )
            .await,
        Err(Error::Full)
    );
    assert_eq!(room.usage(), (0, 0, 0));
}
#[tokio::test]
async fn bounds() {
    let room = Room::for_memory(0);
    let reader = Reader::new(room.clone(), 2 * MIB);
    for n in [
        0,
        1,
        65535,
        65536,
        65537,
        MIB - 1,
        MIB,
        MIB + 1,
        2 * MIB,
        2 * MIB + 1,
    ] {
        let data = vec![7; n];
        let mut h = HeaderMap::new();
        let result = reader
            .read(
                &mut h,
                chunks(data.chunks(65536).map(Bytes::copy_from_slice).collect()),
            )
            .await;
        if n > 2 * MIB {
            assert_eq!(result, Err(Error::TooLarge));
            continue;
        }
        assert_eq!(result.unwrap().as_ref(), data);
        assert_eq!(h["content-length"], n.to_string());
        assert_eq!(room.usage(), (0, 0, 0));
    }
    for v in ["2", "4", "-1", "+3", ""] {
        assert_eq!(
            reader
                .read(&mut header("content-length", v), Body::from("abc"))
                .await,
            Err(Error::Invalid),
            "{v}"
        );
    }
    let mut h = header("content-length", "3");
    h.insert("transfer-encoding", "chunked".parse().unwrap());
    assert_eq!(
        reader.read(&mut h, Body::from("abc")).await,
        Err(Error::Invalid)
    );
    let mut h = header("content-length", "3");
    assert_eq!(reader.read(&mut h, Body::from("abc")).await.unwrap(), "abc");
    let max = Reader::new(room.clone(), usize::MAX);
    assert_eq!(
        max.read(
            &mut header("content-length", &(LIMIT + 1).to_string()),
            Body::empty()
        )
        .await,
        Err(Error::TooLarge)
    );
    let broken = Body::from_stream(stream::iter([
        Ok(Bytes::from(vec![2; MIB])),
        Err(std::io::Error::other("disconnect")),
    ]));
    assert_eq!(
        reader.read(&mut HeaderMap::new(), broken).await,
        Err(Error::Invalid)
    );
    assert_eq!(room.usage(), (0, 0, 0));
    for (e, status) in [
        (Error::TooLarge, 413),
        (Error::Unsupported, 415),
        (Error::Invalid, 400),
        (Error::Timeout, 408),
        (Error::Full, 503),
    ] {
        let reply = e.into_response();
        assert_eq!(reply.status(), status);
        assert_eq!(reply.headers()["connection"], "close");
    }
}
#[test]
fn zstd_header_budget() {
    use body::decode::zstd_window;
    let check = |bytes: &[u8]| zstd_window(&[&[0x28, 0xb5, 0x2f, 0xfd][..], bytes].concat(), LIMIT);
    for (bytes, window) in [
        (&[0x20, 0][..], 0),
        (&[0x20, 255], 255),
        (&[0x60, 0, 0], 256),
        (&[0x60, 0, 3], 1024),
        (&[0xa0, 0, 0, 16, 0], MIB),
        (&[0x80, 0x58, 0, 0, 64, 0], 2 * MIB),
        (&[0x00, 0x59], 2 * MIB + MIB / 4),
        (&[0x00, 0x98], LIMIT),
        (&[0x21, 42, 17], 17),
        (&[0x22, 42, 42, 18], 18),
        (&[0x23, 42, 42, 42, 42, 19], 19),
        (&[0xe0, 0, 0, 0, 32, 0, 0, 0, 0], LIMIT),
    ] {
        assert_eq!(check(bytes), Ok(window));
        for cut in 0..bytes.len() {
            assert_eq!(check(&bytes[..cut]), Err(Error::Invalid));
        }
    }
    for invalid in [&[0x08, 0][..], &[0x10, 0], &[0x20], &[0x40, 0, 0]] {
        assert_eq!(check(invalid), Err(Error::Invalid));
    }
    assert_eq!(
        zstd_window(&[0x50, 0x2a, 0x4d, 0x18, 0, 0, 0, 0], LIMIT),
        Err(Error::Invalid)
    );
    for huge in [
        &[0, 0x99][..],
        &[0, 0xff],
        &[0xa0, 1, 0, 0, 32],
        &[0xe0, 0, 0, 0, 0, 1, 0, 0, 0],
    ] {
        assert_eq!(check(huge), Err(Error::TooLarge));
    }
}
#[tokio::test]
async fn frames() {
    let room = Room::for_memory(0);
    let reader = Reader::new(room.clone(), 1024);
    for raw in [
        "gzip, gzip",
        "gzip, identity",
        "zstd, gzip",
        "gzip, zstd",
        "br",
        "deflate",
        "",
    ] {
        assert_eq!(
            reader
                .read(&mut header("content-encoding", raw), Body::empty())
                .await,
            Err(Error::Unsupported)
        );
    }
    let mut h = header("content-encoding", "gzip");
    h.append("content-encoding", "gzip".parse().unwrap());
    assert_eq!(
        reader.read(&mut h, Body::empty()).await,
        Err(Error::Invalid)
    );
    let mut h = header("content-encoding", "identity");
    assert_eq!(reader.read(&mut h, Body::from("abc")).await.unwrap(), "abc");
    assert!(!h.contains_key("content-encoding"));
    for enc in ["gzip", "X-GZIP", "ZsTd"] {
        let compress = |data: &[u8]| match enc {
            "ZsTd" => zstd::bulk::compress(data, 3).unwrap(),
            _ => gzip(data),
        };
        let data = vec![4; 1024];
        let wire = compress(&data);
        let mut h = header("content-encoding", enc);
        h.insert("content-length", wire.len().into());
        assert_eq!(
            reader
                .read(
                    &mut h,
                    chunks(wire.iter().map(|b| Bytes::from(vec![*b])).collect())
                )
                .await
                .unwrap()
                .as_ref(),
            data
        );
        assert_eq!(h["content-length"], "1024");
        assert!(!h.contains_key("content-encoding"));
        for end in 0..wire.len() {
            assert_eq!(
                reader
                    .read(
                        &mut header("content-encoding", enc),
                        Body::from(wire[..end].to_vec())
                    )
                    .await,
                Err(Error::Invalid),
                "cut {end}"
            );
        }
        for bad in [
            compress(&wire),
            compress(&gzip(b"hello")),
            compress(&[0x28, 0xb5, 0x2f, 0xfd, 0x20, 0, 1, 0, 0]),
            [wire.clone(), vec![0]].concat(),
            wire.repeat(2),
            vec![1, 2, 3],
        ] {
            assert_eq!(
                reader
                    .read(&mut header("content-encoding", enc), Body::from(bad))
                    .await,
                Err(Error::Invalid)
            );
        }
        for n in [1025, 65536] {
            let bomb = compress(&vec![0; n]);
            assert!(bomb.len() < 1024);
            assert_eq!(
                reader
                    .read(&mut header("content-encoding", enc), Body::from(bomb))
                    .await,
                Err(Error::TooLarge)
            );
        }
    }
    assert_eq!(room.usage(), (0, 0, 0));
}
#[tokio::test]
async fn zstd_stream() {
    let room = Room::for_memory(0);
    let read = |bytes: Vec<u8>| {
        let reader = Reader::new(room.clone(), 1024);
        async move {
            reader
                .read(&mut header("content-encoding", "zstd"), Body::from(bytes))
                .await
        }
    };
    // Single-segment frame written by libzstd 1.5.7.
    let literal = vec![
        0x28, 0xb5, 0x2f, 0xfd, 0x20, 3, 0x19, 0, 0, b'a', b'a', b'a',
    ];
    assert_eq!(read(literal.clone()).await.unwrap(), "aaa");
    // Unknown content size. Stop expansion even without a declared length.
    let bomb = zstd::stream::encode_all(&vec![0; 65536][..], 3).unwrap();
    assert_eq!(read(bomb).await, Err(Error::TooLarge));
    let huge = vec![0x28, 0xb5, 0x2f, 0xfd, 0, 0x99, 1, 0, 0];
    assert_eq!(read(huge).await, Err(Error::TooLarge));
    let mut bad_block = literal.clone();
    bad_block[6] = 7;
    assert_eq!(read(bad_block).await, Err(Error::Invalid));
    assert_eq!(room.usage(), (0, 0, 0));
    let tight = Room::new(MIB, 2 * MIB);
    let reader = Reader::new(tight.clone(), 1024);
    assert_eq!(
        reader
            .read(&mut header("content-encoding", "zstd"), Body::from(literal))
            .await,
        Err(Error::Full)
    );
    assert_eq!(tight.usage(), (0, 0, 0));
}
#[tokio::test(start_paused = true)]
async fn read_deadline() {
    let room = Room::new(MIB, 6 * MIB);
    let reader = Reader::new(room.clone(), LIMIT);
    for abort in [true, false] {
        let stream = stream::iter([Ok::<_, std::io::Error>(Bytes::from(vec![5; MIB]))])
            .chain(stream::pending());
        let mut h = header("content-length", &(2 * MIB).to_string());
        let mut slow = Box::pin(reader.read(&mut h, Body::from_stream(stream)));
        assert!(poll!(&mut slow).is_pending());
        assert_eq!(room.usage(), (0, MIB, 0));
        let other = reader
            .read(&mut HeaderMap::new(), Body::from(vec![1; MIB]))
            .await
            .unwrap();
        assert_eq!(other.len(), MIB);
        drop(other);
        if abort {
            drop(slow);
        } else {
            advance(Duration::from_secs(59)).await;
            assert!(poll!(&mut slow).is_pending());
            advance(Duration::from_secs(1)).await;
            assert_eq!(slow.await, Err(Error::Timeout));
        }
        assert_eq!(room.usage(), (0, 0, 0));
    }
    let delayed = stream::iter(*b"ab").then(|b| async move {
        tokio::time::sleep(Duration::from_secs(55)).await;
        Ok::<_, std::io::Error>(Bytes::from(vec![b]))
    });
    let bytes = reader
        .read(&mut HeaderMap::new(), Body::from_stream(delayed))
        .await
        .unwrap();
    advance(Duration::from_secs(1000)).await;
    assert_eq!(bytes, "ab");
    drop(bytes);
    let mut headers = header("content-encoding", "gzip");
    let mut expanded = Box::pin(reader.read(&mut headers, Body::from(gzip(&vec![1; 2 * MIB]))));
    assert!(poll!(&mut expanded).is_pending());
    assert!(room.usage().1 > 512 << 10);
    drop(expanded);
    assert_eq!(room.usage(), (0, 0, 0));
}
#[tokio::test(start_paused = true)]
async fn empty_chunks_do_not_reset_idle() {
    let room = Room::for_memory(0);
    let reader = Reader::new(room.clone(), 128);
    let empty = stream::iter([Bytes::new(), Bytes::new()]).then(|b| async move {
        tokio::time::sleep(Duration::from_secs(35)).await;
        Ok::<_, std::io::Error>(b)
    });
    assert_eq!(
        reader
            .read(&mut HeaderMap::new(), Body::from_stream(empty))
            .await,
        Err(Error::Timeout)
    );
    let valid = chunks(vec![Bytes::new(), Bytes::from_static(b"ok")]);
    assert_eq!(
        reader.read(&mut HeaderMap::new(), valid).await.unwrap(),
        "ok"
    );
    assert_eq!(room.usage(), (0, 0, 0));
    let mut h = header("content-type", "application/json");
    h.append("content-type", "text/plain".parse().unwrap());
    assert!(!body::inference_content_type(&h));
    assert!(!body::inference_content_type(&header(
        "content-type",
        "multipart/form-data"
    )));
}
#[tokio::test]
async fn interrupted_socket() {
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
        time::timeout,
    };
    let room = Room::new(MIB, 4 * MIB);
    let reader = Reader::new(room.clone(), MIB);
    let app = reader.wrap(Router::new().route("/", post(|b: Bytes| async move { b })));
    let sock = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let addr = sock.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(sock, app).await.unwrap() });
    timeout(Duration::from_secs(5), async {
        let mut slow = TcpStream::connect(addr).await.unwrap();
        slow.write_all(b"POST / HTTP/1.1\r\nHost: localhost\r\nContent-Length: 100\r\n\r\nabc")
            .await
            .unwrap();
        while room.usage().1 == 0 {
            tokio::task::yield_now().await;
        }
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let response = client
            .post(format!("http://{addr}/"))
            .body("fast")
            .send()
            .await
            .unwrap();
        assert_eq!(response.text().await.unwrap(), "fast");
        assert_eq!(room.usage(), (0, 3, 0));
        drop(slow);
        while room.usage().1 != 0 {
            tokio::task::yield_now().await;
        }
        let mut large = TcpStream::connect(addr).await.unwrap();
        large
            .write_all(b"POST / HTTP/1.1\r\nHost: localhost\r\nContent-Length: 1048577\r\n\r\n")
            .await
            .unwrap();
        let mut reply = String::new();
        large.read_to_string(&mut reply).await.unwrap();
        assert!(reply.starts_with("HTTP/1.1 413 "));
        assert!(reply.to_ascii_lowercase().contains("connection: close"));
    })
    .await
    .unwrap();
    assert_eq!(room.usage(), (0, 0, 0));
    server.abort();
    assert!(server.await.unwrap_err().is_cancelled());
}
#[tokio::test]
async fn body_socket() {
    let room = Room::for_memory(0);
    let reader = Reader::new(room.clone(), 1024);
    let routes = Router::new().route(
        "/echo",
        post(|h: HeaderMap, b: Bytes| async move {
            assert!(!h.contains_key("content-encoding"));
            assert_eq!(h["content-length"], b.len().to_string());
            b
        }),
    );
    let sock = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let url = format!("http://{}/echo", sock.local_addr().unwrap());
    let task = tokio::spawn(async move { axum::serve(sock, reader.wrap(routes)).await.unwrap() });
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let r = client
        .post(&url)
        .header("content-encoding", "gzip")
        .header("content-type", "application/json; charset=utf-8")
        .body(gzip(b"{}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.text().await.unwrap(), "{}");
    for mime in ["application/x-www-form-urlencoded", "text/plain"] {
        let r = client
            .post(&url)
            .header("content-type", mime)
            .body("{}")
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 200);
        for key in ["origin", "sec-fetch-site"] {
            let r = client
                .post(&url)
                .header("content-type", mime)
                .header(key, "local")
                .body("{}")
                .send()
                .await
                .unwrap();
            assert_eq!(r.status(), 415);
        }
    }
    let r = client.post(&url).body(vec![0; 1025]).send().await.unwrap();
    assert_eq!(r.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(r.headers()["connection"], "close");
    let r = client
        .get(&url)
        .header("origin", "local")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 405);
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert_eq!(room.usage(), (0, 0, 0));
}
