use std::{convert::Infallible, time::Duration};

use axum::{
    Router,
    body::{Body, Bytes},
    http::{HeaderMap, Method, Uri},
    response::Response,
};
use tokio::{
    net::TcpListener,
    sync::{mpsc, oneshot},
    task::JoinHandle,
    time::timeout,
};
use tokio_stream::wrappers::ReceiverStream;

const FIRST: &str = "data: {\"id\":\"c1\",\"model\":\"m1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"}}]}\n\n";
pub const END: &str = "data: {\"id\":\"c1\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";

pub struct Call {
    pub method: Method,
    pub uri: Uri,
    pub headers: HeaderMap,
    pub body: Bytes,
}

pub struct Upstream {
    pub url: String,
    pub calls: mpsc::Receiver<(Call, oneshot::Sender<Response>)>,
    stop: oneshot::Sender<()>,
    task: JoinHandle<std::io::Result<()>>,
}

impl Upstream {
    pub async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (tx, calls) = mpsc::channel(4);
        let (stop, done) = oneshot::channel();
        let app = Router::new().fallback(
            move |method: Method, uri: Uri, headers: HeaderMap, body: Bytes| {
                let tx = tx.clone();
                async move {
                    // The pinned CLI also polls vendor balances over HTTPS.
                    // This fixture only handles plain HTTP. Never open a tunnel.
                    if method == Method::CONNECT {
                        return Response::builder().status(403).body(Body::empty()).unwrap();
                    }
                    let (reply, rx) = oneshot::channel();
                    tx.send((
                        Call {
                            method,
                            uri,
                            headers,
                            body,
                        },
                        reply,
                    ))
                    .await
                    .unwrap();
                    rx.await.unwrap()
                }
            },
        );
        let task = tokio::spawn(async move {
            axum::serve(listener, app)
                .with_graceful_shutdown(async {
                    let _ = done.await;
                })
                .await
        });
        Self {
            url,
            calls,
            stop,
            task,
        }
    }

    pub async fn exchange(
        &mut self,
        request: reqwest::RequestBuilder,
        response: Response,
    ) -> (Call, reqwest::Response) {
        let (mut calls, reply) = self.sequence(request, [response]).await;
        (calls.pop().unwrap(), reply)
    }

    pub async fn pending(&mut self) -> (Call, oneshot::Sender<Response>) {
        timeout(Duration::from_secs(6), self.calls.recv())
            .await
            .expect("missing upstream request")
            .unwrap()
    }

    pub async fn answer(&mut self, response: Response) -> Call {
        let (call, reply) = self.pending().await;
        reply.send(response).unwrap();
        call
    }

    pub async fn sequence<const N: usize>(
        &mut self,
        request: reqwest::RequestBuilder,
        responses: [Response; N],
    ) -> (Vec<Call>, reqwest::Response) {
        let answer = async {
            let mut calls = Vec::new();
            for response in responses {
                calls.push(self.answer(response).await);
            }
            calls
        };
        let (call, result) = timeout(Duration::from_secs(10), async {
            tokio::join!(answer, request.send())
        })
        .await
        .expect("gateway did not forward the request or stalled the reply");
        (call, result.unwrap())
    }

    pub fn assert_idle(&mut self) {
        assert!(
            matches!(self.calls.try_recv(), Err(mpsc::error::TryRecvError::Empty)),
            "unexpected upstream request"
        );
    }

    pub async fn stop(mut self) {
        self.assert_idle();
        self.stop.send(()).unwrap();
        timeout(Duration::from_secs(5), self.task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }
}

pub fn json_reply(body: &'static str) -> Response {
    Response::builder()
        .header("content-type", "application/json")
        .body(Body::from(body))
        .unwrap()
}

pub fn stream_reply() -> (Response, mpsc::Sender<Result<&'static str, Infallible>>) {
    let (tx, rx) = mpsc::channel(2);
    tx.try_send(Ok(FIRST)).unwrap();
    let response = Response::builder()
        .header("content-type", "text/event-stream")
        .body(Body::from_stream(ReceiverStream::new(rx)))
        .unwrap();
    (response, tx)
}
