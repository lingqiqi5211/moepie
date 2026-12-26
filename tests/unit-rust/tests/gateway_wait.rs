//! Real HTTP on loopback. Advance the runtime clock only while the provider
//! is deliberately quiet, so connecting and reading sockets use normal time.
use std::{convert::Infallible, future::IntoFuture, net::SocketAddr, time::Duration};

use axum::{Router, body::Body, http::Response, routing::post};
use futures_util::{StreamExt, stream};
use moepie_core::providers::GatewayConfig;
use serde_json::json;
use tokio::{
    net::TcpListener,
    sync::{oneshot, watch},
    time,
};

/// Restores real time even when the caller is dropped halfway, as the provider
/// is when the gateway gives up on it.
struct Paused;

impl Drop for Paused {
    fn drop(&mut self) {
        time::resume();
    }
}

async fn quiet(seconds: u64) {
    time::pause();
    let _paused = Paused;
    time::sleep(Duration::from_secs(seconds)).await;
}

async fn check(header_wait: u64, body_wait: u64, expected: u16) {
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config = json!({"providers":[{"id":"p", "models":["m"],
        "chat":format!("http://{}/v1", upstream.local_addr().unwrap())}]});
    let app = moepie_gateway::router(GatewayConfig::parse(config.to_string().as_bytes()).unwrap())
        .unwrap();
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
        if expected == 504 {
            // Loopback can lag on a busy machine. The gateway has dropped the
            // provider by now, so real time must not expire the test clock.
            let (late, arrived) = oneshot::channel();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(100));
                let _ = late.send(());
            });
            arrived.await.unwrap();
        }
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

#[tokio::test]
async fn inference_distinguishes_damaged_encodings_from_unsupported_ones() {
    let app = moepie_gateway::router(GatewayConfig::default()).unwrap();
    let gateway = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1/responses", gateway.local_addr().unwrap());
    let client = async {
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        for (coding, expected) in [("gzip", 400), ("zstd", 400), ("br", 415), ("identity", 400)] {
            let reply = http
                .post(&url)
                .header("Content-Encoding", coding)
                .body("invalid")
                .send()
                .await
                .unwrap();
            assert_eq!(reply.status(), expected);
            if expected == 415 {
                assert!(
                    reply
                        .text()
                        .await
                        .unwrap()
                        .contains("unsupported request encoding")
                );
            }
        }
    };
    tokio::select! {
        _ = axum::serve(gateway,app.into_make_service_with_connect_info::<SocketAddr>()).into_future()=>panic!("gateway stopped"),
        res=time::timeout(Duration::from_secs(10),client)=>res.unwrap(),
    }
}

#[tokio::test]
async fn body_idle_deadline_renews_and_oversize_headers_fail_early() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let app = moepie_gateway::router(GatewayConfig::default()).unwrap();
    let gateway = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = gateway.local_addr().unwrap();
    let client = async {
        for (len, status) in [(536870913, "413"), (536870912, "408")] {
            let mut conn = tokio::net::TcpStream::connect(addr).await.unwrap();
            conn.write_all(
                format!(
                    "POST /responses HTTP/1.1\r\nHost: {addr}\r\nContent-Length: {len}\r\n\r\n{{"
                )
                .as_bytes(),
            )
            .await
            .unwrap();
            time::sleep(Duration::from_millis(20)).await;
            if status == "408" {
                quiet(50).await;
                conn.write_all(b" ").await.unwrap();
                time::sleep(Duration::from_millis(20)).await;
                quiet(30).await;
                assert_eq!(
                    conn.try_read(&mut [0; 1]).unwrap_err().kind(),
                    std::io::ErrorKind::WouldBlock
                );
                quiet(31).await;
            }
            let mut reply = String::new();
            conn.read_to_string(&mut reply).await.unwrap();
            assert!(reply.starts_with(&format!("HTTP/1.1 {status} ")), "{reply}");
        }
    };
    tokio::select! {
        _ = axum::serve(gateway,app.into_make_service_with_connect_info::<SocketAddr>()).into_future()=>panic!("gateway stopped"),
        res=time::timeout(Duration::from_secs(120),client)=>res.unwrap(),
    }
}

#[tokio::test]
async fn large_inference_reaches_the_provider() {
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config = json!({"providers":[{"id":"p","models":["m"],
        "chat":format!("http://{}/v1", upstream.local_addr().unwrap())}]});
    let app = moepie_gateway::router(GatewayConfig::parse(config.to_string().as_bytes()).unwrap())
        .unwrap();
    let gateway = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/chat/completions", gateway.local_addr().unwrap());
    let mock = Router::new().route(
        "/v1/chat/completions",
        post(|body: Body| async {
            let bytes = axum::body::to_bytes(body, 17 << 20).await.unwrap();
            assert!(bytes.len() > 16 << 20 && bytes.ends_with(b"end\"}"));
            axum::Json(json!({"model":"m","choices":[]}))
        }),
    );
    let client = async {
        let res = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .post(url)
            .body(format!(
                r#"{{"model":"p/m","messages":[],"extra":"{}end"}}"#,
                "x".repeat(16 << 20)
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 200);
        assert_eq!(
            res.json::<serde_json::Value>().await.unwrap()["model"],
            "p/m"
        );
    };
    tokio::select! {
        _ = axum::serve(upstream,mock).into_future()=>panic!("provider stopped"),
        _ = axum::serve(gateway,app.into_make_service_with_connect_info::<SocketAddr>()).into_future()=>panic!("gateway stopped"),
        res=time::timeout(Duration::from_secs(30),client)=>res.unwrap(),
    }
}
