use super::*;
use axum::{Router, body::Body, routing::get};
use std::future::IntoFuture;
use tokio::{net::TcpListener, sync::mpsc, time::timeout};

struct Notify(mpsc::UnboundedSender<()>);
impl Drop for Notify {
    fn drop(&mut self) {
        let _ = self.0.send(());
    }
}

#[tokio::test]
async fn loopback_cancel_and_cut() {
    const FIRST: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}],\"usage\":{\"prompt_tokens\":3}}\n\n";
    let (closed, mut observed) = mpsc::unbounded_channel();
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = socket.local_addr().unwrap();
    let app = Router::new()
        .route(
            "/wait",
            get(move || {
                let notify = Notify(closed.clone());
                async move {
                    let pending = stream::poll_fn(move |_| {
                        let _ = &notify;
                        std::task::Poll::Pending
                    });
                    Body::from_stream(stream::iter([Ok::<_, io::Error>(FIRST)]).chain(pending))
                }
            }),
        )
        .route("/both", get(|| async { format!("{TEXT}{ERROR}") }));
    let client = async {
        let c = reqwest::Client::builder().no_proxy().build().unwrap();
        let upstream = c.get(format!("http://{addr}/wait")).send().await.unwrap();
        let pass = ready(hold(upstream, rules(Chat), &mut KeepAlive::default()).await);
        let (tx, rx) = oneshot::channel();
        let mut s = pass
            .into_body(move |o| tx.send((o.ended, o.usage.input)).unwrap())
            .into_data_stream();
        assert_eq!(s.next().await.unwrap().unwrap(), FIRST);
        drop(s);
        assert_eq!(rx.await.unwrap(), (Ended::Disconnected, Some(3)));
        assert_eq!(observed.recv().await, Some(()));
        let upstream = c.get(format!("http://{addr}/both")).send().await.unwrap();
        let (out, o) = collect(ready(
            hold(upstream, rules(Chat), &mut KeepAlive::default()).await,
        ))
        .await;
        assert!(out.starts_with(TEXT.as_bytes()));
        assert_eq!(o.ended, Ended::Failed);
        assert_eq!(o.failure.unwrap().effective_status, 429);
    };
    tokio::select! {
        _=axum::serve(socket,app).into_future()=>panic!("server stopped"),
        result=timeout(Duration::from_secs(10),client)=>result.expect("upstream kept alive after drop"),
    }
}

#[tokio::test(start_paused = true)]
async fn buffered_metadata_keeps_the_prefix() {
    for buffering in [true, false] {
        let mut r = rules(Responses);
        r.streaming = false;
        let header = if buffering {
            "data: {\"type\":\"response.metadata\",\"safety_buffering\":true}\n\n"
        } else {
            ": hello\n\n"
        };
        let delayed = stream::once(async {
            tokio::time::sleep(Duration::from_secs(20)).await;
            Ok(Bytes::from_static(
                b"data: {\"type\":\"response.in_progress\"}\n\n",
            ))
        });
        let up = response(
            stream::iter([Ok(Bytes::from_static(header.as_bytes()))])
                .chain(delayed)
                .chain(stream::iter([Ok(Bytes::from_static(ERROR.as_bytes()))])),
        );
        let h = hold(up, r, &mut KeepAlive::default()).await;
        let raw = format!("{header}data: {{\"type\":\"response.in_progress\"}}\n\n{ERROR}");
        if buffering {
            let failure = failed(h);
            assert_eq!(failure.effective_status, 429);
            assert_eq!(failure.body, raw);
        } else {
            let (bytes, outcome) = collect(ready(h)).await;
            assert_eq!(outcome.ended, Ended::Failed);
            assert_eq!(bytes, raw);
        }
    }
}
