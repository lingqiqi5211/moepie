//! A single write can put even 32 MiB into a Windows loopback socket. Give
//! hyper a bounded transport instead so the last frame really is pending.
use super::{Connection, Hub, http};
use axum::{
    Router,
    body::{Body, Bytes, HttpBody},
    routing::{get, post},
};
use hyper::body::{Frame, SizeHint};
use std::{
    convert::Infallible,
    future::poll_fn,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, DuplexStream, duplex},
    sync::mpsc,
    time::{sleep, timeout},
};

const LARGE: usize = 64 * 1024;
type Client = BufReader<DuplexStream>;

async fn slow_reader(request: &[u8]) -> (Client, mpsc::Receiver<Bytes>) {
    let (send, uploads) = mpsc::channel(1);
    let app = Router::new()
        .route("/", get(async || "next"))
        .route("/large", get(async || Bytes::from(vec![b'x'; LARGE])))
        .route(
            "/upload",
            post(async move |mut body: Body| {
                // Keep the body open while answering. Observe both data frames
                // without waiting for the next request to release the trailers.
                tokio::spawn(async move {
                    for _ in 0..2 {
                        let frame = poll_fn(|cx| Pin::new(&mut body).poll_frame(cx))
                            .await
                            .unwrap();
                        let chunk = frame.unwrap().into_data().unwrap();
                        send.send(chunk).await.unwrap();
                    }
                });
                Bytes::from(vec![b'x'; LARGE])
            }),
        );
    let hub = Arc::new(Hub::new(app));
    let at = "127.0.0.1:0".parse().unwrap();
    let facts = Connection {
        local: at,
        peer: at,
        tls: false,
    };
    let (io, client) = duplex(1024);
    tokio::spawn(async move { http(&hub, io, facts, hub.stage.subscribe()).await });
    let mut client = BufReader::new(client);
    client.write_all(request).await.unwrap();
    head(&mut client).await;
    (client, uploads)
}

async fn head(client: &mut Client) {
    let mut lines = String::new();
    while !lines.ends_with("\r\n\r\n") {
        assert!(client.read_line(&mut lines).await.unwrap() > 0);
    }
    assert!(lines.starts_with("HTTP/1.1 200"), "{lines}");
}

async fn read_late(client: &mut Client) {
    sleep(Duration::from_secs(360)).await;
    let mut body = vec![0; LARGE];
    client.read_exact(&mut body).await.unwrap();
    assert!(body.iter().all(|b| *b == b'x'));
}

async fn closes_after(client: &mut Client, seconds: u64) {
    let mut buf = [0];
    assert!(
        timeout(Duration::from_secs(seconds - 1), client.read(&mut buf))
            .await
            .is_err()
    );
    assert_eq!(
        timeout(Duration::from_secs(2), client.read(&mut buf))
            .await
            .unwrap()
            .unwrap(),
        0
    );
}

const GET: &[u8] = b"GET /large HTTP/1.1\r\nHost: localhost\r\n\r\n";

#[tokio::test(start_paused = true)]
async fn pipelined_request_waits_for_flush() {
    let (mut client, _) = slow_reader(GET).await;
    client.write_all(b"GET / HTTP/1.1\r\n").await.unwrap();
    read_late(&mut client).await;
    sleep(Duration::from_secs(25)).await;
    client.write_all(b"Host: localhost\r\n\r\n").await.unwrap();
    head(&mut client).await;
    let mut body = [0; 4];
    client.read_exact(&mut body).await.unwrap();
    assert_eq!(&body, b"next");
    closes_after(&mut client, 300).await;
}

#[tokio::test(start_paused = true)]
async fn partial_header_gets_thirty_seconds_after_flush() {
    let (mut client, _) = slow_reader(GET).await;
    client.write_all(b"G").await.unwrap();
    read_late(&mut client).await;
    closes_after(&mut client, 30).await;
}

#[tokio::test(start_paused = true)]
async fn idle_starts_after_flush() {
    let (mut client, _) = slow_reader(GET).await;
    read_late(&mut client).await;
    closes_after(&mut client, 300).await;
}

#[tokio::test(start_paused = true)]
async fn upload_tail_does_not_cut_the_reply() {
    let (mut client, mut uploads) =
        slow_reader(b"POST /upload HTTP/1.1\r\nHost: localhost\r\nContent-Length: 4\r\n\r\na")
            .await;
    assert_eq!(uploads.recv().await.unwrap(), "a");
    client.write_all(b"bcd").await.unwrap();
    assert_eq!(uploads.recv().await.unwrap(), "bcd");
    read_late(&mut client).await;
}

/// Ready again before hyper yields. The last frame fills its buffer, so it
/// flushes the frame first and drops the body afterwards.
struct Late(u8);
const FULL: usize = 1 << 20;
impl HttpBody for Late {
    type Data = Bytes;
    type Error = Infallible;
    fn poll_frame(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        self.0 += 1;
        match self.0 {
            1 => Poll::Pending,
            2 => Poll::Ready(Some(Ok(Frame::data(vec![b'x'; FULL].into())))),
            _ => Poll::Ready(None),
        }
    }
    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(FULL as u64)
    }
}

#[tokio::test(start_paused = true)]
async fn idle_starts_when_the_body_outlives_its_flush() {
    let app = Router::new().route("/", get(async || Body::new(Late(0))));
    let hub = Arc::new(Hub::new(app));
    let at = "127.0.0.1:0".parse().unwrap();
    let facts = Connection {
        local: at,
        peer: at,
        tls: false,
    };
    // The request is there before the connection is polled at all.
    let (io, client) = duplex(2 * FULL);
    let mut client = BufReader::new(client);
    client
        .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .await
        .unwrap();
    tokio::spawn(async move { http(&hub, io, facts, hub.stage.subscribe()).await });
    head(&mut client).await;
    let mut body = vec![0; FULL];
    client.read_exact(&mut body).await.unwrap();
    closes_after(&mut client, 300).await;
}
