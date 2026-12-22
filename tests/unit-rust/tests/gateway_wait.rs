//! Real HTTP on loopback. Advance the runtime clock only while the provider
//! is deliberately quiet, so connecting and reading sockets use normal time.
use std::{convert::Infallible, future::IntoFuture, net::SocketAddr, time::Duration};

use axum::{Router, body::Body, http::Response, routing::post};
use futures_util::{StreamExt, stream};
use moepie_core::providers::Catalog;
use serde_json::json;
use tokio::{net::TcpListener, sync::watch, time};

async fn quiet(seconds: u64) {
    time::pause();
    time::sleep(Duration::from_secs(seconds)).await;
    time::resume();
}

async fn check(header_wait: u64, body_wait: u64, expected: u16) {
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config = json!({"providers":[{"id":"p", "models":["m"],
        "chat":format!("http://{}/v1", upstream.local_addr().unwrap())}]});
    let app =
        moepie_gateway::router(Catalog::parse(config.to_string().as_bytes()).unwrap()).unwrap();
    let gateway = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://{}/v1/chat/completions",
        gateway.local_addr().unwrap()
    );
    let (finish, ready) = watch::channel(());
    let mock = Router::new().route(
        "/v1/chat/completions",
        post(move || {
            let mut ready = ready.clone();
            async move {
                if header_wait > 0 {
                    quiet(header_wait).await;
                }
                let first = stream::once(async { Ok::<_, Infallible>(": first\n\n") });
                let last = stream::once(async move {
                    let _ = ready.changed().await;
                    Ok::<_, Infallible>("data: [DONE]\n\n")
                });
                Response::builder()
                    .header("content-type", "text/event-stream")
                    .body(Body::from_stream(first.chain(last)))
                    .unwrap()
            }
        }),
    );
    let service = app.into_make_service_with_connect_info::<SocketAddr>();
    let client = async {
        let mut reply = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .post(url)
            .json(&json!({"model":"p/m", "stream":true}))
            .send()
            .await
            .unwrap();
        assert_eq!(reply.status(), expected);
        if expected == 200 {
            assert_eq!(reply.chunk().await.unwrap().unwrap(), ": first\n\n");
            if body_wait > 0 {
                quiet(body_wait).await;
            }
            finish.send(()).unwrap();
            assert_eq!(reply.text().await.unwrap(), "data: [DONE]\n\n");
        }
    };
    tokio::select! {
        _ = axum::serve(upstream, mock).into_future() => panic!("mock stopped"),
        _ = axum::serve(gateway, service).into_future() => panic!("gateway stopped"),
        result = time::timeout(Duration::from_secs(630), client) => result.expect("relay stalled"),
    }
}

#[tokio::test]
async fn slow_provider_can_think_before_sending_headers() {
    check(599, 0, 200).await;
}

#[tokio::test]
async fn no_response_headers_in_ten_minutes_times_out() {
    check(601, 0, 504).await;
}

#[tokio::test]
async fn the_header_deadline_does_not_cut_off_an_open_stream() {
    check(0, 601, 200).await;
}
