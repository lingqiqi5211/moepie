use super::*;
use std::{sync::Arc, task::Poll};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex};

const GET: &[u8] = b"GET /cb?state=one&code=test HTTP/1.1\r\nHost: 127.0.0.1:1234\r\n\r\n";

fn destination() -> (Arc<Destination>, oneshot::Receiver<Answer>) {
    let (send, receive) = oneshot::channel();
    let d = Destination {
        redirect: "http://127.0.0.1:1234/cb".into(),
        state: "one".into(),
        listener: Mutex::new(None),
        send: Mutex::new(Some(send)),
    };
    (Arc::new(d), receive)
}

async fn response(mut socket: DuplexStream) {
    socket.write_all(GET).await.unwrap();
    let mut reply = String::new();
    socket.read_to_string(&mut reply).await.unwrap();
    assert!(reply.starts_with("HTTP/1.1 200 "));
    assert!(reply.ends_with("Return to Moepie to check sign-in."));
}

#[tokio::test]
async fn short_writes_finish_before_the_callback_wakes_exchange() {
    let (d, mut rx) = destination();
    let (browser, socket) = duplex(8);
    let mut offered = Some(socket);
    let listen = async {
        let serving = d.serve(|_| offered.take().map_or(Poll::Pending, |s| Poll::Ready(Ok(s))));
        tokio::select! {
            biased;
            _ = serving => rx.await,
            answer = &mut rx => answer,
        }
    };
    timeout(Duration::from_secs(5), async {
        let (code, ()) = tokio::join!(listen, response(browser));
        assert_eq!(code.unwrap().unwrap(), "test");
    })
    .await
    .unwrap();
}

#[tokio::test(start_paused = true)]
async fn eight_connections_bound_idle_work_and_release_capacity_at_timeout() {
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    let (d, _rx) = destination();
    let (tx, mut incoming) = tokio::sync::mpsc::channel(9);
    let accepted = Arc::new(AtomicUsize::new(0));
    let count = accepted.clone();
    let mut browsers = Vec::new();
    for _ in 0..9 {
        let (browser, socket) = duplex(1024);
        browsers.push(browser);
        tx.send(socket).await.unwrap();
    }
    let listen = tokio::spawn(async move {
        d.serve(|cx| {
            incoming.poll_recv(cx).map(|socket| {
                count.fetch_add(1, SeqCst);
                Ok(socket.unwrap())
            })
        })
        .await;
    });
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    assert_eq!(accepted.load(SeqCst), 8);
    tokio::time::advance(Duration::from_secs(3)).await;
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    assert_eq!(accepted.load(SeqCst), 9);
    response(browsers.pop().unwrap()).await;
    timeout(Duration::from_secs(5), listen)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn transient_accept_errors_leave_the_next_connection_usable() {
    let (d, mut rx) = destination();
    let (browser, socket) = duplex(1024);
    let mut offered = [
        Err(ErrorKind::Interrupted.into()),
        Err(ErrorKind::ConnectionAborted.into()),
        Err(ErrorKind::WouldBlock.into()),
        Ok(socket),
    ]
    .into_iter();
    timeout(Duration::from_secs(5), async {
        tokio::join!(
            async {
                d.serve(|_| offered.next().map_or(Poll::Pending, Poll::Ready))
                    .await;
                assert!(
                    offered.next().is_none(),
                    "accept stopped on a transient error"
                );
            },
            response(browser)
        );
        assert_eq!(rx.try_recv().unwrap().unwrap(), "test");
    })
    .await
    .unwrap();
}
