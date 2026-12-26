//! Real HTTP on loopback with a manually advanced clock for long waits.
use std::{convert::Infallible, future::IntoFuture, net::SocketAddr, time::Duration};

use axum::{Router, body::Body, http::Response, routing::post};
use futures_util::{StreamExt, stream};
use moepie_core::providers::GatewayConfig;
use serde_json::json;
use tokio::{net::TcpListener, sync::watch, time};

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
    time::advance(Duration::from_secs(seconds)).await;
    tokio::task::yield_now().await;
}

#[path = "gateway_wait/headers.rs"]
mod headers;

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
